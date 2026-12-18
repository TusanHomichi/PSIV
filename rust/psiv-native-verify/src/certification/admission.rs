//! Tool resolution, `psiv-gate lock` outer admission queries/commands, lazy
//! oracle host lookup, and the `PR_SET_PDEATHSIG` exec trampoline (`#887`).

mod artifacts;
mod completion;

pub(crate) use completion::{WORKER_REQUEST, WorkerReceipt, worker_exit};

pub(crate) use artifacts::verifier_path;

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use psiv_oracle::host_binary::{
    CertifyFrameDump, DEFAULT_CC, EndingVerifyFrameDump, HostBinary, HostConfig, NO_REBUILD_ENV,
    RamPatchSpec, RebuildPolicy, ensure as ensure_oracle_host, rebuilding_allowed_from_value,
};

use crate::godot::{VERSION_FILE, find_on_path, is_executable_file};

use super::cli::OracleOption;
use super::display::XvfbConfig;
use super::flags::CertifyFlags;
use super::orchestrate::{
    ChildOutcome, exit_status_u8, run_supervised_child, signal_exit_code, stopped_signal,
};
use super::types::Recipe;

/// Environment override naming the `psiv-gate` executable (shared with
/// `tools/gate_binary.py` and `psiv-gate gate`).
pub const GATE_BINARY_ENV: &str = "PSIV_GATE_BINARY";

/// Environment override naming the headless oracle host executable.
pub const ORACLE_HOST_ENV: &str = "PSIV_ORACLE_HOST";

/// Heavy-lock environment markers exported by `psiv-gate lock run`.
pub const HEAVY_LOCK_HELD_ENV: &str = "PSIV_HEAVY_LOCK_HELD";
pub const HEAVY_LOCK_CLASS_ENV: &str = "PSIV_HEAVY_LOCK_CLASS";
pub const HEAVY_LOCK_SLOTS_ENV: &str = "PSIV_HEAVY_LOCK_SLOTS";

/// Internal `PR_SET_PDEATHSIG` exec trampoline subcommand.
pub const PDEATHSIG_SUBCOMMAND: &str = "__exec-pdeathsig";

const EXIT_REFUSED: u8 = 2;

/// Discover the repository root from an explicit `--root` or by walking up from
/// the current working directory until `.godot-version` and `rust/Cargo.toml`
/// are found.
pub fn resolve_repo_root(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        let meta = fs::metadata(path)
            .map_err(|error| format!("cannot inspect --root {}: {error}", path.display()))?;
        if !meta.is_dir() {
            return Err(format!("--root {} is not a directory", path.display()));
        }
        return fs::canonicalize(path)
            .map_err(|error| format!("cannot resolve --root {}: {error}", path.display()));
    }
    let cwd = std::env::current_dir()
        .map_err(|error| format!("cannot determine current working directory: {error}"))?;
    for candidate in cwd.ancestors() {
        if candidate.join(VERSION_FILE).is_file() && candidate.join("rust/Cargo.toml").is_file() {
            return Ok(candidate.to_path_buf());
        }
    }
    Ok(cwd)
}

pub(crate) fn require_executable_path(path: &Path, label: &str) -> Result<PathBuf, String> {
    if !is_executable_file(path) {
        return Err(format!(
            "{label} is not an executable file: {}",
            path.display()
        ));
    }
    std::path::absolute(path)
        .map_err(|error| format!("cannot resolve {label} {}: {error}", path.display()))
}

/// Resolve an explicit tool override or look up `default_name` on `PATH`.
pub fn resolve_tool(
    explicit: Option<&Path>,
    default_name: &str,
    label: &str,
    path_var: Option<&str>,
) -> Result<PathBuf, String> {
    resolve_tool_os(explicit, default_name, label, path_var.map(OsStr::new))
}

pub(crate) fn resolve_tool_os(
    explicit: Option<&Path>,
    default_name: &str,
    label: &str,
    path_var: Option<&OsStr>,
) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        return require_executable_path(path, label);
    }
    find_on_path(default_name, path_var)
        .ok_or_else(|| format!("missing {label}: `{default_name}` not found on PATH"))
}

/// Default packages built under `--class extension` by `certify`.
pub(crate) const EXTENSION_BUILD_PACKAGES: &[&str] =
    &["psiv-godot", "psiv-compare", "psiv-native-verify"];

/// Resolved heavy-lock admission backend for `psiv-native-verify` commands.
///
/// Explicit `--gate-bin` / `PSIV_GATE_BINARY` overrides are preserved and fail
/// closed when invalid. By default, when neither override is set, admission
/// runs self-contained through the linked `psiv-gate` crate without probing
/// sibling binaries, `rust/target/**`, or `PATH`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateAdmission {
    /// Explicit `--gate-bin` or `PSIV_GATE_BINARY` external lock helper.
    External(PathBuf),
    /// Self-contained in-process admission using linked `psiv-gate` APIs.
    InProcess,
}

/// Outcome of running an admitted extension build or inner locked command.
pub(crate) enum AdmissionOutcome {
    /// Admitted command ran (or was cancelled by a stop signal) and exited.
    Exit(u8),
    /// Admission or command launch was refused (caller prints refusal, exit 2).
    Refused(String),
}

/// Resolve heavy-lock admission from explicit `--gate-bin` / `PSIV_GATE_BINARY`
/// overrides, defaulting to [`GateAdmission::InProcess`] when neither is set.
///
/// Never probes sibling executables, `rust/target/**`, or `PATH`, and never
/// falls back to in-process admission after an invalid explicit override.
pub fn resolve_gate_admission(
    explicit: Option<&Path>,
    env: &BTreeMap<String, String>,
) -> Result<GateAdmission, String> {
    if let Some(path) = explicit {
        return require_executable_path(path, "--gate-bin").map(GateAdmission::External);
    }
    if let Some(raw) = env.get(GATE_BINARY_ENV) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(format!("{GATE_BINARY_ENV} is set but empty"));
        }
        let validated = require_executable_path(Path::new(trimmed), GATE_BINARY_ENV)?;
        return Ok(GateAdmission::External(validated));
    }
    Ok(GateAdmission::InProcess)
}

#[cfg(target_os = "linux")]
fn in_process_heavy_lock_path(root: &Path) -> Result<PathBuf, String> {
    let heavy_override = std::env::var_os("PSIV_HEAVY_LOCK");
    let paths = psiv_gate::locations::LockPaths::detect(
        root,
        heavy_override.as_deref(),
        psiv_gate::supervise::run_cancellable,
    )
    .map_err(|error| format!("cannot resolve heavy lock path: {error}"))?;
    Ok(if paths.heavy.is_absolute() {
        paths.heavy
    } else {
        root.join(paths.heavy)
    })
}

#[cfg(not(target_os = "linux"))]
fn in_process_heavy_lock_path(_root: &Path) -> Result<PathBuf, String> {
    Err(format!(
        "in-process heavy-lock admission requires Linux; pass --gate-bin or set {GATE_BINARY_ENV}"
    ))
}

fn query_gate_lock(gate_bin: &Path, root: &Path, args: &[&str]) -> Result<String, String> {
    let output = crate::preflight_output(
        Command::new(gate_bin)
            .arg("lock")
            .args(args)
            .current_dir(root),
    )
    .map_err(|error| format!("cannot run lock helper {}: {error}", gate_bin.display()))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if !detail.is_empty() {
            return Err(detail);
        }
        return Err(format!(
            "lock helper {} exited with status {}",
            gate_bin.display(),
            output.status.code().unwrap_or(1)
        ));
    }
    String::from_utf8(output.stdout).map_err(|error| {
        format!(
            "lock helper {} emitted non-UTF-8 output: {error}",
            gate_bin.display()
        )
    })
}

fn query_external_godot_slots(gate_bin: &Path, root: &Path) -> Result<usize, String> {
    let raw = query_gate_lock(gate_bin, root, &["slots"])?;
    let trimmed = raw
        .strip_suffix('\n')
        .ok_or_else(|| format!("malformed godot slots output from lock helper: {raw:?}"))?;
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "malformed godot slots output from lock helper: {raw:?}"
        ));
    }
    let slots: usize = trimmed
        .parse()
        .map_err(|_| format!("malformed godot slots output from lock helper: {raw:?}"))?;
    if slots == 0 {
        return Err(format!(
            "malformed godot slots output from lock helper: {raw:?}"
        ));
    }
    Ok(slots)
}

/// Query the configured Godot slot cap via explicit external `psiv-gate` or
/// linked `psiv_gate::reservation::cap()`.
pub fn query_godot_slots(gate: &GateAdmission, root: &Path) -> Result<usize, String> {
    match gate {
        GateAdmission::External(gate_bin) => query_external_godot_slots(gate_bin, root),
        GateAdmission::InProcess => {
            #[cfg(target_os = "linux")]
            {
                let _ = root;
                psiv_gate::reservation::cap()
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = root;
                Err(format!(
                    "in-process heavy-lock admission requires Linux; pass --gate-bin or set {GATE_BINARY_ENV}"
                ))
            }
        }
    }
}

fn query_external_heavy_lock_path(gate_bin: &Path, root: &Path) -> Result<PathBuf, String> {
    let raw = query_gate_lock(gate_bin, root, &[])?;
    let trimmed = raw
        .strip_suffix('\n')
        .ok_or_else(|| format!("malformed heavy lock path output from lock helper: {raw:?}"))?;
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\0') {
        return Err(format!(
            "malformed heavy lock path output from lock helper: {raw:?}"
        ));
    }
    Ok(PathBuf::from(trimmed))
}

/// Query the repository's heavy-lock path via explicit external `psiv-gate` or
/// linked `psiv_gate::locations::LockPaths`.
pub fn query_heavy_lock_path(gate: &GateAdmission, root: &Path) -> Result<PathBuf, String> {
    match gate {
        GateAdmission::External(gate_bin) => query_external_heavy_lock_path(gate_bin, root),
        GateAdmission::InProcess => in_process_heavy_lock_path(root),
    }
}

/// Verify the real reservation before an internal worker creates files.
#[cfg(target_os = "linux")]
pub(crate) fn verify_godot_handoff(
    gate_bin: Option<&Path>,
    root: &Path,
    env: &BTreeMap<String, String>,
) -> Result<(), String> {
    use psiv_gate::reservation::{Request, Reservation};

    let gate = resolve_gate_admission(gate_bin, env)?;
    let path = query_heavy_lock_path(&gate, root)?;
    Reservation::verify_inherited(
        &path,
        Request {
            class: "godot",
            slots: 1,
            priority: false,
        },
    )
}

/// The portable helper reports its lock path and the compatible class it
/// granted. Only Linux has the additional ancestor descriptor checks.
#[cfg(not(target_os = "linux"))]
pub(crate) fn verify_godot_handoff(
    gate_bin: Option<&Path>,
    root: &Path,
    env: &BTreeMap<String, String>,
) -> Result<(), String> {
    let gate = resolve_gate_admission(gate_bin, env)?;
    let held = is_heavy_lock_already_held(&gate, root, env)?;
    let compatible = match env.get(HEAVY_LOCK_CLASS_ENV).map(String::as_str) {
        Some("exclusive") => true,
        Some("godot") => env
            .get(HEAVY_LOCK_SLOTS_ENV)
            .and_then(|n| n.parse::<usize>().ok())
            .is_some_and(|n| n > 0),
        _ => false,
    };
    if held && compatible {
        Ok(())
    } else {
        Err("worker requires a matching Godot reservation from the lock helper".into())
    }
}

pub(crate) fn is_heavy_lock_already_held(
    gate: &GateAdmission,
    root: &Path,
    env: &BTreeMap<String, String>,
) -> Result<bool, String> {
    let Some(held) = env.get(HEAVY_LOCK_HELD_ENV).filter(|v| !v.is_empty()) else {
        return Ok(false);
    };
    let lock_path = query_heavy_lock_path(gate, root)?;
    match gate {
        GateAdmission::External(_) => Ok(paths_match(Path::new(held), &lock_path)),
        GateAdmission::InProcess => {
            #[cfg(target_os = "linux")]
            {
                Ok(psiv_gate::reservation::is_heavy_lock_marked(&lock_path))
            }
            #[cfg(not(target_os = "linux"))]
            {
                Ok(paths_match(Path::new(held), &lock_path))
            }
        }
    }
}

pub(crate) use psiv_gate::cargo_artifacts::paths_match;

#[cfg(target_os = "linux")]
fn pdeathsig_prefix(self_exe: &Path) -> [OsString; 4] {
    [
        self_exe.as_os_str().to_os_string(),
        OsString::from(PDEATHSIG_SUBCOMMAND),
        OsString::from(std::process::id().to_string()),
        OsString::from("--"),
    ]
}

/// Build a [`Command`] for `program`, optionally wrapped in this binary's
/// Linux `PR_SET_PDEATHSIG(SIGTERM)` exec trampoline so a `SIGKILL`ed parent
/// cannot orphan long-lived helper or capture host subprocesses.
#[must_use]
pub fn build_pdeathsig_command(trampoline: Option<&Path>, program: &Path) -> Command {
    #[cfg(target_os = "linux")]
    if let Some(self_exe) = trampoline {
        let prefix = pdeathsig_prefix(self_exe);
        let mut cmd = Command::new(&prefix[0]);
        cmd.args(&prefix[1..]).arg(program);
        return cmd;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = trampoline;
    Command::new(program)
}

/// Construct an [`XvfbConfig`] armed with `PR_SET_PDEATHSIG(SIGTERM)` via this
/// binary's internal trampoline on Linux.
#[must_use]
pub fn build_xvfb_config_with_trampoline(
    flags: &CertifyFlags,
    xvfb_bin: &Path,
    self_exe: &Path,
) -> XvfbConfig {
    let config = XvfbConfig::from_flags(flags).with_program(xvfb_bin.as_os_str());
    #[cfg(target_os = "linux")]
    {
        config.with_prefix(pdeathsig_prefix(self_exe))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = self_exe;
        config
    }
}

/// Build a `psiv-gate lock run --class extension -- <cargo> build -p <pkg>... --manifest-path rust/Cargo.toml` command.
#[must_use]
pub fn build_extension_packages_command(
    gate_bin: &Path,
    cargo_bin: &Path,
    root: &Path,
    packages: &[&str],
) -> Command {
    let mut cmd = Command::new(gate_bin);
    cmd.args(["lock", "run", "--class", "extension", "--"])
        .arg(cargo_bin);
    configure_extension_build(cmd, root, packages)
}

fn configure_extension_build(mut cmd: Command, root: &Path, packages: &[&str]) -> Command {
    cmd.arg("build");
    for package in packages {
        cmd.args(["-p", package]);
    }
    // Both the run-root snapshot and the locked worker consume this target.
    // A caller's CARGO_TARGET_DIR must not divert one side of that handoff.
    cmd.args([
        "--manifest-path",
        "rust/Cargo.toml",
        "--target-dir",
        "rust/target",
        "--locked",
    ])
    .current_dir(root)
    .stdin(Stdio::null());
    cmd
}

/// Build the `psiv-gate lock run --class extension -- <cargo> build ...` command.
#[must_use]
pub fn build_extension_build_command(gate_bin: &Path, cargo_bin: &Path, root: &Path) -> Command {
    build_extension_packages_command(gate_bin, cargo_bin, root, EXTENSION_BUILD_PACKAGES)
}

/// Build the `psiv-gate lock run --class godot --slots <jobs> -- <self> certify ...`
/// outer admission command.
#[must_use]
pub fn build_godot_lock_command(
    gate_bin: &Path,
    self_exe: &Path,
    jobs: usize,
    inner_args: &[OsString],
    root: &Path,
) -> Command {
    let mut cmd = Command::new(gate_bin);
    cmd.args(["lock", "run", "--class", "godot", "--slots"])
        .arg(jobs.to_string())
        .arg("--")
        .arg(self_exe)
        .args(inner_args)
        .current_dir(root);
    cmd
}

fn run_in_process_reservation(
    root: &Path,
    class: &str,
    slots: usize,
    command: &mut Command,
) -> AdmissionOutcome {
    #[cfg(target_os = "linux")]
    {
        if let Some(sig) = stopped_signal() {
            return AdmissionOutcome::Exit(signal_exit_code(sig));
        }
        let lock_path = match in_process_heavy_lock_path(root) {
            Ok(path) => path,
            Err(error) => {
                if let Some(sig) = stopped_signal() {
                    return AdmissionOutcome::Exit(signal_exit_code(sig));
                }
                return AdmissionOutcome::Refused(error);
            }
        };
        let request = psiv_gate::reservation::Request {
            class,
            priority: false,
            slots,
        };
        let mut stderr = io::stderr();
        match psiv_gate::reservation::Reservation::run_configured_command(
            &lock_path,
            request,
            command,
            None,
            &mut stderr,
        ) {
            Ok(code) => AdmissionOutcome::Exit(code),
            Err(error) => {
                if let Some(sig) = stopped_signal() {
                    return AdmissionOutcome::Exit(signal_exit_code(sig));
                }
                AdmissionOutcome::Refused(error)
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, class, slots, command);
        AdmissionOutcome::Refused(format!(
            "in-process heavy-lock admission requires Linux; pass --gate-bin or set {GATE_BINARY_ENV}"
        ))
    }
}

/// Run `cargo build -p <packages...> --manifest-path rust/Cargo.toml` under an
/// `extension`-class heavy-lock reservation (either explicit external helper or
/// self-contained linked `psiv-gate` reservation).
pub(crate) fn run_admitted_extension_build(
    gate: &GateAdmission,
    cargo_bin: &Path,
    root: &Path,
    packages: &[&str],
) -> AdmissionOutcome {
    let mut command = match gate {
        GateAdmission::External(bin) => {
            build_extension_packages_command(bin, cargo_bin, root, packages)
        }
        GateAdmission::InProcess => {
            configure_extension_build(Command::new(cargo_bin), root, packages)
        }
    };
    command.arg(psiv_gate::cargo_artifacts::REPORT_FLAG);
    let report = match psiv_gate::cargo_artifacts::capture(root, &mut command) {
        Ok(report) => report,
        Err(error) => {
            return AdmissionOutcome::Refused(format!("cannot record Cargo artifacts: {error}"));
        }
    };
    let result = match gate {
        GateAdmission::External(gate_bin) => match run_supervised_child(&mut command, gate_bin) {
            Ok(ChildOutcome::Stopped(sig)) => AdmissionOutcome::Exit(signal_exit_code(sig)),
            Ok(ChildOutcome::Exited(status)) => AdmissionOutcome::Exit(exit_status_u8(status)),
            Err(error) => AdmissionOutcome::Refused(error),
        },
        GateAdmission::InProcess => run_in_process_reservation(root, "extension", 1, &mut command),
    };
    if let AdmissionOutcome::Exit(0) = result
        && let Err(error) = artifacts::verify(report, root, packages)
    {
        return AdmissionOutcome::Refused(format!("cannot verify Cargo artifacts: {error}"));
    }
    result
}

fn configure_bevy_capture_build(mut cmd: Command, root: &Path, target_dir: &Path) -> Command {
    cmd.arg("build")
        .arg("--locked")
        .arg("--manifest-path")
        .arg(root.join("bevy/Cargo.toml"))
        .arg("--bin")
        .arg(super::bevy::BEVY_CAPTURE_BINARY)
        .arg("--target-dir")
        .arg(target_dir)
        .current_dir(root)
        .stdin(Stdio::null());
    cmd
}

/// Build the Bevy workspace's `psiv-bevy-capture` host under an
/// `extension`-class heavy-lock reservation (either explicit external helper
/// or self-contained linked `psiv-gate` reservation).
pub(crate) fn run_admitted_bevy_capture_build(
    gate: &GateAdmission,
    cargo_bin: &Path,
    root: &Path,
    target_dir: &Path,
    expected_host: &Path,
) -> AdmissionOutcome {
    let mut command = match gate {
        GateAdmission::External(bin) => {
            let mut cmd = Command::new(bin);
            cmd.args(["lock", "run", "--class", "extension", "--"])
                .arg(cargo_bin);
            configure_bevy_capture_build(cmd, root, target_dir)
        }
        GateAdmission::InProcess => {
            configure_bevy_capture_build(Command::new(cargo_bin), root, target_dir)
        }
    };
    command.arg(psiv_gate::cargo_artifacts::REPORT_FLAG);
    let report = match psiv_gate::cargo_artifacts::capture(root, &mut command) {
        Ok(report) => report,
        Err(error) => {
            return AdmissionOutcome::Refused(format!("cannot record Cargo artifacts: {error}"));
        }
    };
    let result = match gate {
        GateAdmission::External(gate_bin) => match run_supervised_child(&mut command, gate_bin) {
            Ok(ChildOutcome::Stopped(sig)) => AdmissionOutcome::Exit(signal_exit_code(sig)),
            Ok(ChildOutcome::Exited(status)) => AdmissionOutcome::Exit(exit_status_u8(status)),
            Err(error) => AdmissionOutcome::Refused(error),
        },
        GateAdmission::InProcess => run_in_process_reservation(root, "extension", 1, &mut command),
    };
    if let AdmissionOutcome::Exit(0) = result
        && let Err(error) = artifacts::verify_bevy_capture(report, root, expected_host)
    {
        return AdmissionOutcome::Refused(format!("cannot verify Cargo artifacts: {error}"));
    }
    result
}

/// Keep the same destination on both sides of the lock handoff.
pub(crate) struct ReceiptDirectory {
    path: PathBuf,
    reserved: bool,
}

impl ReceiptDirectory {
    pub(crate) fn try_select(
        requested: &mut Option<PathBuf>,
        default: impl FnOnce() -> Result<PathBuf, String>,
    ) -> Result<Self, String> {
        if let Some(path) = requested.as_ref() {
            return Ok(Self {
                path: path.clone(),
                reserved: false,
            });
        }
        // Several launches can be queued in the same second. Claim an
        // empty directory atomically before handing its name to the gate.
        let base = default()?;
        let parent = base.parent().ok_or("missing receipt directory parent")?;
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        for suffix in 0..=u32::MAX {
            let mut path = base.clone().into_os_string();
            if suffix != 0 {
                path.push(format!("-{suffix}"));
            }
            let path = PathBuf::from(path);
            match fs::create_dir(&path) {
                Ok(()) => {
                    *requested = Some(path.clone());
                    return Ok(Self {
                        path,
                        reserved: true,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("cannot reserve {}: {e}", path.display())),
            }
        }
        Err(format!("no free receipt directory for {}", base.display()))
    }

    pub(crate) fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for ReceiptDirectory {
    fn drop(&mut self) {
        if self.reserved {
            // Cancellation before admission may leave an empty reservation.
            let _ = fs::remove_dir(&self.path);
        }
    }
}

/// Hand off `self_exe <inner_args...>` under a `godot`-class heavy-lock
/// reservation with `jobs` slots (either explicit external helper or
/// self-contained linked `psiv-gate` reservation).
pub(crate) fn run_admitted_godot_handoff(
    gate: &GateAdmission,
    self_exe: &Path,
    jobs: usize,
    inner_args: &[OsString],
    root: &Path,
    extra_env: &[(String, OsString)],
    receipt: WorkerReceipt<impl FnOnce(&serde_json::Value) -> bool>,
) -> AdmissionOutcome {
    let _ = io::stdout().flush();
    let _ = io::stderr().flush();

    if let Some(sig) = stopped_signal() {
        return AdmissionOutcome::Exit(signal_exit_code(sig));
    }

    match gate {
        GateAdmission::External(gate_bin) => {
            let mut lock_cmd = build_godot_lock_command(gate_bin, self_exe, jobs, inner_args, root);
            for (key, value) in extra_env {
                lock_cmd.env(key, value);
            }
            let receipt = match receipt.prepare(&mut lock_cmd) {
                Ok(pending) => pending,
                Err(error) => return AdmissionOutcome::Refused(error),
            };
            match run_supervised_child(&mut lock_cmd, gate_bin) {
                Ok(ChildOutcome::Stopped(sig)) => AdmissionOutcome::Exit(signal_exit_code(sig)),
                Ok(ChildOutcome::Exited(status)) if status.success() => {
                    let result = receipt.verify();
                    if let Some(sig) = stopped_signal() {
                        return AdmissionOutcome::Exit(signal_exit_code(sig));
                    }
                    match result {
                        Ok(()) => AdmissionOutcome::Exit(0),
                        Err(error) => AdmissionOutcome::Refused(error),
                    }
                }
                Ok(ChildOutcome::Exited(status)) => AdmissionOutcome::Exit(exit_status_u8(status)),
                Err(error) => AdmissionOutcome::Refused(error),
            }
        }
        GateAdmission::InProcess => {
            let mut inner_cmd = Command::new(self_exe);
            inner_cmd
                .args(inner_args)
                .current_dir(root)
                .env_remove(WORKER_REQUEST);
            for (key, value) in extra_env {
                inner_cmd.env(key, value);
            }
            run_in_process_reservation(root, "godot", jobs, &mut inner_cmd)
        }
    }
}

pub(crate) fn resolve_explicit_oracle_host(
    option: &OracleOption,
    env: &BTreeMap<String, String>,
) -> Result<Option<PathBuf>, String> {
    match option {
        OracleOption::VerifyOnly => Ok(None),
        OracleOption::HostCommand(path) => require_executable_path(path, "--oracle-host").map(Some),
        OracleOption::Auto => match env.get(ORACLE_HOST_ENV) {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(format!("{ORACLE_HOST_ENV} is set but empty"));
                }
                require_executable_path(Path::new(trimmed), ORACLE_HOST_ENV).map(Some)
            }
            None => Ok(None),
        },
    }
}

pub(crate) fn host_config_for_repo(repo_root: &Path, env: &BTreeMap<String, String>) -> HostConfig {
    let rebuild = if rebuilding_allowed_from_value(env.get(NO_REBUILD_ENV).map(String::as_str)) {
        RebuildPolicy::Allow
    } else {
        RebuildPolicy::Refuse
    };
    let mut config = HostConfig::for_repo(repo_root).with_rebuild(rebuild);
    if let Some(path_var) = env.get("PATH")
        && let Some(cc) = find_on_path(DEFAULT_CC, Some(OsStr::new(path_var)))
    {
        config = config.with_cc(cc);
    }
    config
}

pub(crate) fn ensure_oracle_host_lazy(
    repo_root: &Path,
    env: &BTreeMap<String, String>,
    cancel: Option<&AtomicBool>,
) -> Result<HostBinary, String> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err("interrupted while resolving oracle host".to_owned());
    }
    let config = host_config_for_repo(repo_root, env);
    ensure_oracle_host(&config).map_err(|error| error.to_string())
}

fn parse_ram_patches(patches: &[&str]) -> Result<Vec<RamPatchSpec>, String> {
    patches
        .iter()
        .map(|patch| RamPatchSpec::parse(patch).map_err(|error| error.to_string()))
        .collect()
}

pub(crate) fn build_certify_frame_dump(
    repo_root: &Path,
    recipe: &Recipe<'_>,
    out_dir: &Path,
) -> Result<CertifyFrameDump, String> {
    recipe.validate()?;
    let ram_patches = parse_ram_patches(recipe.patches)?;
    Ok(CertifyFrameDump::new(
        repo_root,
        repo_root.join(recipe.tape),
        recipe.frames.to_vec(),
        out_dir,
        ram_patches,
    ))
}

pub(crate) fn build_ending_frame_dump(
    repo_root: &Path,
    recipe: &Recipe<'_>,
    oracle_dir: &Path,
) -> Result<EndingVerifyFrameDump, String> {
    recipe.validate()?;
    let ram_patches = parse_ram_patches(recipe.patches)?;
    Ok(EndingVerifyFrameDump::new(
        repo_root,
        repo_root.join(recipe.tape),
        recipe.frames.to_vec(),
        oracle_dir,
        ram_patches,
    ))
}

/// Entry point for the internal `psiv-native-verify __exec-pdeathsig <PPID> -- <PROGRAM> [ARGS...]`
/// trampoline used to arm `PR_SET_PDEATHSIG(SIGTERM)` before `exec`ing Xvfb
/// or headless capture hosts.
pub fn run_pdeathsig_trampoline(args: &[OsString]) -> u8 {
    let Some((ppid_raw, tail)) = args.split_first() else {
        let _ = writeln!(
            io::stderr(),
            "psiv-native-verify {PDEATHSIG_SUBCOMMAND}: expected <PPID> -- <PROGRAM> [ARGS...]"
        );
        return EXIT_REFUSED;
    };
    let Some((sep, cmd_tail)) = tail.split_first() else {
        let _ = writeln!(
            io::stderr(),
            "psiv-native-verify {PDEATHSIG_SUBCOMMAND}: expected -- <PROGRAM> [ARGS...]"
        );
        return EXIT_REFUSED;
    };
    if sep != OsStr::new("--") {
        let _ = writeln!(
            io::stderr(),
            "psiv-native-verify {PDEATHSIG_SUBCOMMAND}: expected -- separator before program"
        );
        return EXIT_REFUSED;
    }
    let Some((program, program_args)) = cmd_tail.split_first() else {
        let _ = writeln!(
            io::stderr(),
            "psiv-native-verify {PDEATHSIG_SUBCOMMAND}: missing program after --"
        );
        return EXIT_REFUSED;
    };
    if program.is_empty() {
        let _ = writeln!(
            io::stderr(),
            "psiv-native-verify {PDEATHSIG_SUBCOMMAND}: program must not be empty"
        );
        return EXIT_REFUSED;
    }
    let Some(ppid) = ppid_raw
        .to_str()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&pid| pid > 0)
    else {
        let _ = writeln!(
            io::stderr(),
            "psiv-native-verify {PDEATHSIG_SUBCOMMAND}: invalid parent pid {:?}",
            ppid_raw
        );
        return EXIT_REFUSED;
    };

    #[cfg(target_os = "linux")]
    {
        match super::display::exec_with_parent_death_signal(ppid, program, program_args) {
            Ok(()) => 0,
            Err(error) => {
                let _ = writeln!(
                    io::stderr(),
                    "psiv-native-verify {PDEATHSIG_SUBCOMMAND}: {error}"
                );
                126
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (ppid, program, program_args);
        let _ = writeln!(
            io::stderr(),
            "psiv-native-verify {PDEATHSIG_SUBCOMMAND}: PR_SET_PDEATHSIG requires Linux"
        );
        EXIT_REFUSED
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_default_receipts_are_distinct_even_with_an_identical_timestamp() {
        let root = psiv_testkit::scratch_dir("receipt-collision");
        let default = || Ok(root.path().join("build/check/20260101T120000Z-8abd0123"));
        let (mut first, mut other) = (None, None);
        let a = ReceiptDirectory::try_select(&mut first, default).unwrap();
        let b = ReceiptDirectory::try_select(&mut other, default).unwrap();
        assert_ne!(first, other);
        assert_eq!(a.path, default().unwrap());
        assert_eq!(first.as_ref(), Some(&a.path));
        assert_eq!(other.as_ref(), Some(&b.path));
        assert!(a.path.is_dir() && b.path.is_dir());
        fs::write(a.file("receipt.json"), b"kept").unwrap();
        drop(a);
        drop(b);
        assert!(first.as_ref().unwrap().join("receipt.json").is_file());
        assert!(!other.unwrap().exists());
        let next = ReceiptDirectory::try_select(&mut None, default).unwrap();
        assert_ne!(next.path, default().unwrap());

        // Caller-supplied paths are neither renamed nor removed.
        let mut explicit = Some(root.path().join("empty"));
        fs::create_dir(explicit.as_ref().unwrap()).unwrap();
        let selected = ReceiptDirectory::try_select(&mut explicit, || unreachable!()).unwrap();
        assert_eq!(selected.path, explicit.clone().unwrap());
        drop(selected);
        assert!(explicit.unwrap().is_dir());
    }
}
