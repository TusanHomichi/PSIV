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
    GODOT_SLOTS_ENV, LockClass, Need, QueueRank, UNITS_ENV, parse_godot_slots, parse_lock_units,
};
use crate::flock::{self, AncestorScope, ProcEnv};
use crate::handoff;
use crate::lock_reporting::{NativeChannel, RUNNER_WAIT_ENV};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::MetadataExt;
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
    let need_slots = if outer == LockClass::Godot { slots } else { 1 };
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
    use crate::admission::{CLASS_FILE_KIND, GODOT_FILE_KIND, UNIT_FILE_KIND, numbered_path};
    use crate::flock::DeviceId;
    use psiv_testkit::scratch_dir;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;

    fn real_dev_ino(path: &Path) -> (DeviceId, u64) {
        let meta = fs::metadata(path).unwrap();
        (DeviceId::from_raw_dev(meta.dev()), meta.ino())
    }

    fn write_stat(proc_root: &Path, pid: u32, comm: &str, ppid: u32) {
        let dir = proc_root.join(pid.to_string());
        fs::create_dir_all(dir.join("fdinfo")).unwrap();
        fs::write(dir.join("stat"), format!("{pid} ({comm}) S {ppid} 0\n")).unwrap();
    }

    fn write_mountinfo(proc_root: &Path, dev: DeviceId, mountpoint: &Path) {
        fs::create_dir_all(proc_root.join("self")).unwrap();
        let mut line = format!("30 1 {}:{} / ", dev.major, dev.minor).into_bytes();
        for &b in mountpoint.as_os_str().as_bytes() {
            match b {
                b' ' | b'\t' | b'\n' | b'\\' => {
                    line.extend_from_slice(format!("\\{b:03o}").as_bytes());
                }
                other => line.push(other),
            }
        }
        line.extend_from_slice(b" rw - ext4 /dev/root rw\n");
        fs::write(proc_root.join("self").join("mountinfo"), line).unwrap();
    }

    fn lock_record(serial: usize, write: bool, pid_text: &str, dev: DeviceId, ino: u64) -> String {
        let mode = if write { "WRITE" } else { "READ" };
        format!(
            "{serial}: FLOCK  ADVISORY  {mode} {pid_text} {}:{ino} 0 EOF",
            dev.to_hex_string()
        )
    }

    fn clear_fdinfo(proc_root: &Path, pid: u32) {
        let dir = proc_root.join(pid.to_string()).join("fdinfo");
        if dir.exists() {
            fs::remove_dir_all(&dir).unwrap();
        }
        fs::create_dir_all(&dir).unwrap();
    }

    fn set_fdinfo_locks(proc_root: &Path, pid: u32, entries: &[(bool, &str, DeviceId, u64)]) {
        clear_fdinfo(proc_root, pid);
        let dir = proc_root.join(pid.to_string()).join("fdinfo");
        for (idx, &(write, pid_text, dev, ino)) in entries.iter().enumerate() {
            let line = lock_record(idx + 1, write, pid_text, dev, ino);
            fs::write(
                dir.join((idx + 3).to_string()),
                format!("pos:\t0\nflags:\t0100002\nlock:\t{line}\n"),
            )
            .unwrap();
        }
    }

    fn env_overrides(pairs: &[(&str, Option<&str>)]) -> Vec<(OsString, Option<OsString>)> {
        let mut out = vec![
            (OsString::from(HELD), None),
            (OsString::from(CLASS), None),
            (OsString::from(SLOTS), None),
            (OsString::from(GODOT_SLOTS_ENV), None),
            (OsString::from(UNITS_ENV), None),
            (OsString::from(PRIORITY), None),
            (OsString::from(RUNNER_WAIT_ENV), None),
        ];
        for &(k, v) in pairs {
            out.push((OsString::from(k), v.map(OsString::from)));
        }
        out
    }

    fn expect_refused(res: Result<Reservation, ObtainError>) -> String {
        match res {
            Ok(_) => panic!("expected Refused, got Ok"),
            Err(ObtainError::Refused(msg)) => msg,
            Err(ObtainError::Cancelled) => panic!("unexpected Cancelled"),
        }
    }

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

    #[test]
    fn nested_ancestor_class_and_budget_enforced_against_forgeries_and_siblings() {
        let tmp = scratch_dir("reservation-nested-class-budget");
        let base = fs::canonicalize(tmp.path()).unwrap();
        let proc_root = base.join("proc");
        let lock = base.join("heavy.lock");
        File::create(&lock).unwrap();
        let (dev, main_ino) = real_dev_ino(&lock);
        write_mountinfo(&proc_root, dev, &base);
        fs::write(proc_root.join("locks"), b"").unwrap();

        // Chain: init(1) -> grandparent(100) -> parent(200) -> self(300), plus sibling(400).
        write_stat(&proc_root, 1, "init", 0);
        write_stat(&proc_root, 100, "grandparent", 1);
        write_stat(&proc_root, 200, "parent", 100);
        write_stat(&proc_root, 300, "self", 200);
        write_stat(&proc_root, 400, "sibling", 1);

        let proc_env = ProcEnv::synthetic(&proc_root, 300);
        let lock_str = lock.to_str().unwrap();

        // Create numbered unit, class, godot, and non-canonical files.
        let mut build_units = Vec::new();
        for idx in 0..7usize {
            let p = numbered_path(&lock, UNIT_FILE_KIND, idx);
            fs::write(&p, "12 build").unwrap();
            build_units.push(real_dev_ino(&p));
        }
        let mut py_units = Vec::new();
        for idx in 7..10usize {
            let p = numbered_path(&lock, UNIT_FILE_KIND, idx);
            fs::write(&p, "12 python").unwrap();
            py_units.push(real_dev_ino(&p));
        }
        let mut mismatched_units = Vec::new();
        for idx in 10..17usize {
            let p = numbered_path(&lock, UNIT_FILE_KIND, idx);
            fs::write(&p, "24 build").unwrap();
            mismatched_units.push(real_dev_ino(&p));
        }
        let mut non_canonical_units = Vec::new();
        for zeros in 2..9usize {
            let p = base.join(format!("heavy.lock.unit{}", "0".repeat(zeros)));
            fs::write(&p, "12 build").unwrap();
            non_canonical_units.push(real_dev_ino(&p));
        }
        let build_class = numbered_path(&lock, CLASS_FILE_KIND, 0);
        fs::write(&build_class, "none build").unwrap();
        let build_class_di = real_dev_ino(&build_class);

        let godot_class = numbered_path(&lock, CLASS_FILE_KIND, 1);
        fs::write(&godot_class, "none godot").unwrap();
        let godot_class_di = real_dev_ino(&godot_class);

        let mut godot_slots = Vec::new();
        for idx in 0..2usize {
            let p = numbered_path(&lock, GODOT_FILE_KIND, idx);
            fs::write(&p, "3").unwrap();
            godot_slots.push(real_dev_ino(&p));
        }
        let mut godot_units = Vec::new();
        for idx in 10..12usize {
            let p = numbered_path(&lock, UNIT_FILE_KIND, idx);
            // Reuse 10..11 later after mismatched_units checks.
            godot_units.push(p);
        }

        let build_req = Request {
            class: "build",
            priority: false,
            slots: 1,
        };
        let build_budget_env = env_overrides(&[
            (HELD, Some(lock_str)),
            (CLASS, Some("build")),
            (UNITS_ENV, Some("12")),
        ]);
        let build_nobudget_env = env_overrides(&[(HELD, Some(lock_str)), (CLASS, Some("build"))]);

        // 1. Parent holds python (3 units), unrelated sibling 400 holds build (7 units) -> REFUSED.
        let mut sibling_entries = vec![(false, "400", dev, main_ino)];
        sibling_entries.extend(build_units.iter().map(|&(d, i)| (true, "400", d, i)));
        set_fdinfo_locks(&proc_root, 400, &sibling_entries);
        let mut parent_py = vec![(false, "200", dev, main_ino)];
        parent_py.extend(py_units.iter().map(|&(d, i)| (true, "200", d, i)));
        set_fdinfo_locks(&proc_root, 200, &parent_py);
        let msg = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_budget_env),
            &proc_env,
            Box::new(|| false),
        ));
        assert!(msg.contains("without an ancestor lock"), "{msg}");

        // 2. Unbudgeted build ancestor (.class0) under budgeted child (PSIV_LOCK_UNITS=12) -> REFUSED.
        set_fdinfo_locks(
            &proc_root,
            200,
            &[
                (false, "200", dev, main_ino),
                (true, "200", build_class_di.0, build_class_di.1),
            ],
        );
        let msg = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_budget_env),
            &proc_env,
            Box::new(|| false),
        ));
        assert!(msg.contains("PSIV_LOCK_UNITS=12"), "{msg}");
        // Same unbudgeted build ancestor under unbudgeted child -> ADMITTED.
        let ok = Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_nobudget_env),
            &proc_env,
            Box::new(|| false),
        )
        .unwrap();
        assert!(ok.is_nested());
        assert_eq!(ok.class(), LockClass::Build);

        // 3. Budget mismatch (24 build vs PSIV_LOCK_UNITS=12) -> REFUSED.
        let mut parent_mismatch = vec![(false, "200", dev, main_ino)];
        parent_mismatch.extend(mismatched_units.iter().map(|&(d, i)| (true, "200", d, i)));
        set_fdinfo_locks(&proc_root, 200, &parent_mismatch);
        let _ = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_budget_env),
            &proc_env,
            Box::new(|| false),
        ));

        // 4. Insufficient unit count (6 < 7) -> REFUSED.
        let mut parent_six = vec![(false, "200", dev, main_ino)];
        parent_six.extend(build_units[..6].iter().map(|&(d, i)| (true, "200", d, i)));
        set_fdinfo_locks(&proc_root, 200, &parent_six);
        let _ = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_budget_env),
            &proc_env,
            Box::new(|| false),
        ));

        // 5. Shared (LOCK_SH) locks on all 7 build unit files -> REFUSED.
        let mut parent_shared_units = vec![(false, "200", dev, main_ino)];
        parent_shared_units.extend(build_units.iter().map(|&(d, i)| (false, "200", d, i)));
        set_fdinfo_locks(&proc_root, 200, &parent_shared_units);
        let _ = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_budget_env),
            &proc_env,
            Box::new(|| false),
        ));

        // 6. Non-canonical unit filenames (unit00..unit00000000) -> REFUSED.
        let mut parent_noncanon = vec![(false, "200", dev, main_ino)];
        parent_noncanon.extend(
            non_canonical_units
                .iter()
                .map(|&(d, i)| (true, "200", d, i)),
        );
        set_fdinfo_locks(&proc_root, 200, &parent_noncanon);
        let _ = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_budget_env),
            &proc_env,
            Box::new(|| false),
        ));

        // 7. Split across grandparent (main + 3 units) and parent (4 units, no main) -> REFUSED.
        let mut gp_split = vec![(false, "100", dev, main_ino)];
        gp_split.extend(build_units[..3].iter().map(|&(d, i)| (true, "100", d, i)));
        let parent_split: Vec<_> = build_units[3..]
            .iter()
            .map(|&(d, i)| (true, "200", d, i))
            .collect();
        set_fdinfo_locks(&proc_root, 100, &gp_split);
        set_fdinfo_locks(&proc_root, 200, &parent_split);
        let _ = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_budget_env),
            &proc_env,
            Box::new(|| false),
        ));

        // 8. Genuine zero-count nested: grandparent holds full build (7 units + main), parent holds 0.
        let mut gp_full = vec![(false, "100", dev, main_ino)];
        gp_full.extend(build_units.iter().map(|&(d, i)| (true, "100", d, i)));
        set_fdinfo_locks(&proc_root, 100, &gp_full);
        clear_fdinfo(&proc_root, 200);
        let ok_budget = Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_budget_env),
            &proc_env,
            Box::new(|| false),
        )
        .unwrap();
        assert!(ok_budget.is_nested());
        assert_eq!(ok_budget.class(), LockClass::Build);
        // Budgeted ancestor also satisfies unbudgeted child.
        let ok_unbudgeted = Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_nobudget_env),
            &proc_env,
            Box::new(|| false),
        )
        .unwrap();
        assert!(ok_unbudgeted.is_nested());
        // Forging CLASS=exclusive under shared build grandparent -> REFUSED.
        let forged_excl_env = env_overrides(&[(HELD, Some(lock_str)), (CLASS, Some("exclusive"))]);
        let msg = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&forged_excl_env),
            &proc_env,
            Box::new(|| false),
        ));
        assert!(msg.contains("without an exclusive ancestor lock"), "{msg}");

        // 9. Godot slot count, cap, and budget enforcement.
        clear_fdinfo(&proc_root, 100);
        let mut godot_unit_di = Vec::new();
        for p in &godot_units {
            fs::write(p, "12 godot").unwrap();
            godot_unit_di.push(real_dev_ino(p));
        }
        let mut parent_godot = vec![(false, "200", dev, main_ino)];
        parent_godot.extend(godot_slots.iter().map(|&(d, i)| (true, "200", d, i)));
        parent_godot.extend(godot_unit_di.iter().map(|&(d, i)| (true, "200", d, i)));
        set_fdinfo_locks(&proc_root, 200, &parent_godot);
        let godot_req = Request {
            class: "godot",
            priority: false,
            slots: 1,
        };
        let godot_ok_env = env_overrides(&[
            (HELD, Some(lock_str)),
            (CLASS, Some("godot")),
            (SLOTS, Some("2")),
            (GODOT_SLOTS_ENV, Some("3")),
            (UNITS_ENV, Some("12")),
        ]);
        let ok_godot = Reservation::obtain_with_proc_env(
            &lock,
            godot_req,
            Client::LocalBuild,
            &EnvView::new(&godot_ok_env),
            &proc_env,
            Box::new(|| false),
        )
        .unwrap();
        assert_eq!(ok_godot.slots(), 2);

        // Forged higher slot count (3 > held 2) -> REFUSED.
        let godot_forged_slots = env_overrides(&[
            (HELD, Some(lock_str)),
            (CLASS, Some("godot")),
            (SLOTS, Some("3")),
            (GODOT_SLOTS_ENV, Some("3")),
            (UNITS_ENV, Some("12")),
        ]);
        let _ = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            godot_req,
            Client::LocalBuild,
            &EnvView::new(&godot_forged_slots),
            &proc_env,
            Box::new(|| false),
        ));

        // Mismatched PSIV_GODOT_SLOTS (4 vs recorded 3) -> REFUSED.
        let godot_bad_cap = env_overrides(&[
            (HELD, Some(lock_str)),
            (CLASS, Some("godot")),
            (SLOTS, Some("2")),
            (GODOT_SLOTS_ENV, Some("4")),
            (UNITS_ENV, Some("12")),
        ]);
        let _ = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            godot_req,
            Client::LocalBuild,
            &EnvView::new(&godot_bad_cap),
            &proc_env,
            Box::new(|| false),
        ));

        // Unbudgeted godot (.class1 + 2 .godot slots) succeeds without budget, refuses with budget.
        let mut parent_godot_nobudget = vec![(false, "200", dev, main_ino)];
        parent_godot_nobudget.extend(godot_slots.iter().map(|&(d, i)| (true, "200", d, i)));
        parent_godot_nobudget.push((true, "200", godot_class_di.0, godot_class_di.1));
        set_fdinfo_locks(&proc_root, 200, &parent_godot_nobudget);
        let godot_nobudget_env = env_overrides(&[
            (HELD, Some(lock_str)),
            (CLASS, Some("godot")),
            (SLOTS, Some("2")),
            (GODOT_SLOTS_ENV, Some("3")),
        ]);
        Reservation::obtain_with_proc_env(
            &lock,
            godot_req,
            Client::LocalBuild,
            &EnvView::new(&godot_nobudget_env),
            &proc_env,
            Box::new(|| false),
        )
        .unwrap();
        let _ = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            godot_req,
            Client::LocalBuild,
            &EnvView::new(&godot_ok_env),
            &proc_env,
            Box::new(|| false),
        ));

        // Impossible SLOTS (> PSIV_GODOT_SLOTS) refuses even under exclusive ancestor.
        set_fdinfo_locks(&proc_root, 200, &[(true, "200", dev, main_ino)]);
        let godot_over_cap = env_overrides(&[
            (HELD, Some(lock_str)),
            (CLASS, Some("godot")),
            (SLOTS, Some("5")),
            (GODOT_SLOTS_ENV, Some("3")),
        ]);
        let msg = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            godot_req,
            Client::LocalBuild,
            &EnvView::new(&godot_over_cap),
            &proc_env,
            Box::new(|| false),
        ));
        assert!(msg.contains("PSIV_GODOT_SLOTS allows 1 to 3"), "{msg}");
    }

    #[test]
    fn nested_ancestor_handles_fd_transfer_stale_fl_pid_pid_namespaces_and_other_user_fallback() {
        let tmp = scratch_dir("reservation-nested-fd-ns");
        let base = fs::canonicalize(tmp.path()).unwrap();
        let proc_root = base.join("proc");
        let lock = base.join("heavy.lock");
        File::create(&lock).unwrap();
        let (dev, main_ino) = real_dev_ino(&lock);
        write_mountinfo(&proc_root, dev, &base);
        fs::write(proc_root.join("locks"), b"").unwrap();

        write_stat(&proc_root, 1, "init", 0);
        write_stat(&proc_root, 100, "grandparent", 1);
        write_stat(&proc_root, 200, "parent", 100);
        write_stat(&proc_root, 300, "self", 200);

        let proc_env = ProcEnv::synthetic(&proc_root, 300);
        let lock_str = lock.to_str().unwrap();

        let mut build_units = Vec::new();
        for idx in 0..7usize {
            let p = numbered_path(&lock, UNIT_FILE_KIND, idx);
            fs::write(&p, "12 build").unwrap();
            build_units.push(real_dev_ino(&p));
        }
        let mut py_units = Vec::new();
        for idx in 7..10usize {
            let p = numbered_path(&lock, UNIT_FILE_KIND, idx);
            fs::write(&p, "12 python").unwrap();
            py_units.push(real_dev_ino(&p));
        }

        let gate_req = Request {
            class: "exclusive",
            priority: false,
            slots: 1,
        };
        let build_req = Request {
            class: "build",
            priority: false,
            slots: 1,
        };
        let excl_env = env_overrides(&[(HELD, Some(lock_str)), (CLASS, Some("exclusive"))]);
        let build_env = env_overrides(&[
            (HELD, Some(lock_str)),
            (CLASS, Some("build")),
            (UNITS_ENV, Some("12")),
        ]);

        // 1. FD transfer (dead helper fl_pid 9999) and cross-PID-namespace fdinfo (0 / -1)
        // with empty /proc/locks (as Linux emits in a PID namespace after helper reap).
        for printed_pid in ["9999", "0", "-1"] {
            set_fdinfo_locks(&proc_root, 200, &[(true, printed_pid, dev, main_ino)]);
            let gate_ok = Reservation::obtain_with_proc_env(
                &lock,
                gate_req,
                Client::Gate { full: false },
                &EnvView::new(&excl_env),
                &proc_env,
                Box::new(|| false),
            )
            .unwrap();
            assert!(gate_ok.is_nested());
            assert_eq!(gate_ok.class(), LockClass::Exclusive);

            let mut build_entries = vec![(false, printed_pid, dev, main_ino)];
            build_entries.extend(build_units.iter().map(|&(d, i)| (true, printed_pid, d, i)));
            set_fdinfo_locks(&proc_root, 200, &build_entries);
            let build_ok = Reservation::obtain_with_proc_env(
                &lock,
                build_req,
                Client::LocalBuild,
                &EnvView::new(&build_env),
                &proc_env,
                Box::new(|| false),
            )
            .unwrap();
            assert!(build_ok.is_nested());
            assert_eq!(build_ok.class(), LockClass::Build);
        }

        // 2. Unrelated holder in another PID namespace (`-1` in /proc/locks, empty ancestor fdinfo)
        // must fail closed for both Gate and LocalBuild.
        clear_fdinfo(&proc_root, 200);
        let mut ns_locks = vec![lock_record(1, true, "-1", dev, main_ino)];
        for (idx, &(d, i)) in build_units.iter().enumerate() {
            ns_locks.push(lock_record(idx + 2, true, "-1", d, i));
        }
        fs::write(
            proc_root.join("locks"),
            format!("{}\n", ns_locks.join("\n")),
        )
        .unwrap();
        let _ = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            gate_req,
            Client::Gate { full: false },
            &EnvView::new(&excl_env),
            &proc_env,
            Box::new(|| false),
        ));
        let _ = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_env),
            &proc_env,
            Box::new(|| false),
        ));

        // 3. Stale fl_pid in /proc/locks when same-user ancestor handed off FDs and closed its own:
        // readable empty fdinfo on parent 200 must NOT trust stale fl_pid=200 in /proc/locks.
        let mut stale_excl = vec![lock_record(1, true, "200", dev, main_ino)];
        fs::write(
            proc_root.join("locks"),
            format!("{}\n", stale_excl.join("\n")),
        )
        .unwrap();
        let _ = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            gate_req,
            Client::Gate { full: false },
            &EnvView::new(&excl_env),
            &proc_env,
            Box::new(|| false),
        ));
        stale_excl[0] = lock_record(1, false, "200", dev, main_ino);
        for (idx, &(d, i)) in build_units.iter().enumerate() {
            stale_excl.push(lock_record(idx + 2, true, "200", d, i));
        }
        fs::write(
            proc_root.join("locks"),
            format!("{}\n", stale_excl.join("\n")),
        )
        .unwrap();
        let _ = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_env),
            &proc_env,
            Box::new(|| false),
        ));

        // 4. Other-user ancestor (EACCES on /proc/100/fdinfo) falls back to /proc/locks
        // while enforcing class & budget and failing closed if /proc/locks is unreadable.
        let gp_fdinfo = proc_root.join("100").join("fdinfo");
        fs::set_permissions(&gp_fdinfo, fs::Permissions::from_mode(0o000)).unwrap();
        let eacces_enforced = fs::read_dir(&gp_fdinfo).is_err();
        if eacces_enforced {
            // Genuine exclusive in /proc/locks for unreadable grandparent 100 -> ADMITTED.
            fs::write(
                proc_root.join("locks"),
                format!("{}\n", lock_record(1, true, "100", dev, main_ino)),
            )
            .unwrap();
            let gate_ok = Reservation::obtain_with_proc_env(
                &lock,
                gate_req,
                Client::Gate { full: false },
                &EnvView::new(&excl_env),
                &proc_env,
                Box::new(|| false),
            );
            // Genuine budgeted build in /proc/locks for grandparent 100 -> ADMITTED.
            let mut gp_build_lines = vec![lock_record(1, false, "100", dev, main_ino)];
            for (idx, &(d, i)) in build_units.iter().enumerate() {
                gp_build_lines.push(lock_record(idx + 2, true, "100", d, i));
            }
            fs::write(
                proc_root.join("locks"),
                format!("{}\n", gp_build_lines.join("\n")),
            )
            .unwrap();
            let build_ok = Reservation::obtain_with_proc_env(
                &lock,
                build_req,
                Client::LocalBuild,
                &EnvView::new(&build_env),
                &proc_env,
                Box::new(|| false),
            );
            // Python in /proc/locks for grandparent 100 under forged CLASS=build -> REFUSED.
            let mut gp_py_lines = vec![lock_record(1, false, "100", dev, main_ino)];
            for (idx, &(d, i)) in py_units.iter().enumerate() {
                gp_py_lines.push(lock_record(idx + 2, true, "100", d, i));
            }
            fs::write(
                proc_root.join("locks"),
                format!("{}\n", gp_py_lines.join("\n")),
            )
            .unwrap();
            let forged_py = Reservation::obtain_with_proc_env(
                &lock,
                build_req,
                Client::LocalBuild,
                &EnvView::new(&build_env),
                &proc_env,
                Box::new(|| false),
            );
            // Unreadable /proc/locks when grandparent fdinfo is EACCES -> fails closed.
            let broken_env = proc_env.clone().with_proc_locks(&base);
            let broken_locks = Reservation::obtain_with_proc_env(
                &lock,
                build_req,
                Client::LocalBuild,
                &EnvView::new(&build_env),
                &broken_env,
                Box::new(|| false),
            );
            // Restore permissions before assertions so scratch cleanup always succeeds.
            fs::set_permissions(&gp_fdinfo, fs::Permissions::from_mode(0o755)).unwrap();

            assert!(gate_ok.unwrap().is_nested());
            assert!(build_ok.unwrap().is_nested());
            let _ = expect_refused(forged_py);
            let broken_msg = expect_refused(broken_locks);
            assert!(
                broken_msg.contains("cannot verify nested heavy lock"),
                "{broken_msg}"
            );
        } else {
            fs::set_permissions(&gp_fdinfo, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}
