//! Opt-in headless Bevy (`live_planes`, software Vulkan) capture host support
//! for `psiv-native-verify certify` (`#885`, `#887`).
//!
//! Invokes a prebuilt external Bevy host executable with only
//! `--receipt <absolute-fresh-file>` under the same schedule JSON, clone
//! selectors, isolated empty private save directory, and pinned runtime pack
//! used by certification, then strictly validates host exit, path identity,
//! non-symlink artifacts, software Vulkan CPU adapter receipt, native `320x224`
//! PNG dimensions, decoded RGB24 SHA-256 hashes, and unique-tick readbacks.

mod evidence;
pub(crate) use evidence::check_destination;
pub(crate) use evidence::default_destination;
pub use evidence::validate_bevy_host_receipt;
pub(super) use evidence::validate_launch;
pub(crate) use evidence::{
    ReceiptClaim, checked_labeled_shot, checked_shot, native_pixels, read_host_receipt,
    receipt_directory,
};

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use std::io::Write;

use crate::scan::RUNTIME_PACK_NAME;

use super::admission::{build_pdeathsig_command, require_executable_path};
use super::display::spawn_retrying_etxtbsy;
use super::flags::{RETAIL_HEIGHT, RETAIL_WIDTH};
use super::runner::{
    CancelFlags, ExecutionError, LaunchTimeout, TIMEOUT_EXIT_CODE, WaitOutcome, round_tenths,
    wait_cancellable_flags,
};
use super::schedule::{LaunchGroup, ScheduleEntry};
use super::types::{validate_clone_env_entry, validate_sha256_hex};

/// Environment override naming an explicit prebuilt Bevy capture host binary.
/// When neither this nor `--bevy-host` is provided, `certify` resolves and
/// builds the repository's `psiv-bevy-capture` binary by default.
pub const BEVY_HOST_ENV: &str = "PSIV_BEVY_HOST";

/// Environment override naming the Cargo target directory for the Bevy
/// workspace's default `psiv-bevy-capture` binary.
pub const BEVY_TARGET_DIR_ENV: &str = "PSIV_BEVY_TARGET_DIR";

/// Cargo target directory override shared with the portable workspace.
pub const CARGO_TARGET_DIR_ENV: &str = "CARGO_TARGET_DIR";

/// Binary name of the headless Bevy certification/ending capture host.
pub const BEVY_CAPTURE_BINARY: &str = "psiv-bevy-capture";

/// Binary name of the headless Bevy preview/flash-attack host.
pub const BEVY_PREVIEW_BINARY: &str = "psiv-bevy-preview";

/// Binary name of the headless Bevy tape/route replay host.
pub const BEVY_TAPE_BINARY: &str = "psiv-bevy-tape";

pub use psiv_data::capture::{
    BEVY_BACKEND_NAME, BEVY_LIVE_PLANES_PATH, BEVY_REQUIRED_ADAPTER_BACKEND,
    BEVY_REQUIRED_ADAPTER_DEVICE_TYPE, BevyAdapterReceipt,
    CaptureEntryReceipt as BevyCaptureReceipt,
};

/// Remove display selection and all inherited PSIV and WGPU variables.
/// The caller may still select the software Vulkan driver through the loader.
pub const BEVY_STRIPPED_INHERITED_ENV_KEYS: [&str; 4] = [
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "LIBGL_ALWAYS_SOFTWARE",
];

/// Capture backend selected by `psiv-native-verify`.
///
/// Headless Bevy software-Vulkan `live_planes` is the sole capture backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptureBackendKind {
    /// Headless Bevy software-Vulkan `live_planes` capture host.
    #[default]
    Bevy,
}

impl CaptureBackendKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bevy => "bevy",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "bevy" => Ok(Self::Bevy),
            other => Err(format!("invalid --backend {other:?}; expected bevy")),
        }
    }
}

impl fmt::Display for CaptureBackendKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Correlate a completed group with the software adapter used by this run.
pub type BevyHostReceipt = psiv_data::capture::CaptureReceipt<BevyAdapterReceipt>;

/// Per-group validated Bevy receipt provenance recorded inside `certify.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BevyGroupProvenance {
    pub adapter: BevyAdapterReceipt,
    pub readbacks: u64,
    pub receipt: PathBuf,
    /// Digest of the receipt and every scheduled state and image file, in order.
    pub evidence_sha256: String,
}

/// Top-level Bevy backend provenance recorded inside `certify.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BevyReceiptProvenance {
    pub host: PathBuf,
    pub host_sha256: String,
    pub runtime_pack: PathBuf,
    pub pack_manifest_sha256: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapter: Option<BevyAdapterReceipt>,
    pub groups: BTreeMap<String, BevyGroupProvenance>,
}

/// Validated capture artifact derived from one entry of a [`BevyHostReceipt`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedBevyCapture {
    pub tick: u64,
    pub shot: PathBuf,
    pub state: Option<PathBuf>,
    pub shot_file_sha256: String,
    pub rgb_sha256: String,
}

/// Complete validated result of inspecting a Bevy host receipt and its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedBevyReceipt {
    pub evidence_sha256: String,
    pub adapter: BevyAdapterReceipt,
    pub readbacks: u64,
    pub captures: Vec<ValidatedBevyCapture>,
}

/// Observed output for one pair captured inside a Bevy [`LaunchGroup`].
#[derive(Debug, Clone, PartialEq)]
pub struct BevyPairCapture {
    pub shot: PathBuf,
    pub shot_file_sha256: Option<String>,
    pub rgb_sha256: Option<String>,
    pub host_exit: i32,
    pub timed_out: bool,
    pub seconds: f64,
    pub group: String,
    pub run_log: PathBuf,
    pub host_receipt: PathBuf,
    pub host_error: Option<String>,
}

/// Observed output of one completed Bevy launch group.
#[derive(Debug, Clone, PartialEq)]
pub struct BevyGroupLaunchOutput {
    pub group: String,
    pub captures: BTreeMap<String, BevyPairCapture>,
    pub host_exit: i32,
    pub timed_out: bool,
    pub seconds: f64,
    pub run_log: PathBuf,
    pub host_receipt: PathBuf,
    pub adapter: Option<BevyAdapterReceipt>,
    pub readbacks: Option<u64>,
    pub evidence_sha256: Option<String>,
    pub host_error: Option<String>,
}

/// Borrowed inputs required to execute one isolated Bevy [`LaunchGroup`].
pub struct BevyLaunchRequest<'a> {
    pub group: &'a LaunchGroup,
    pub bevy_host: &'a Path,
    pub runtime_pack: &'a Path,
    pub receipt: &'a Path,
    pub inherited_env: &'a BTreeMap<String, String>,
    pub timeout: LaunchTimeout,
}

/// Whether the caller supplied an explicit Bevy host (`--bevy-host` or
/// `PSIV_BEVY_HOST`, including an invalid empty value that must fail closed).
pub fn has_explicit_bevy_host(explicit: Option<&Path>, env: &BTreeMap<String, String>) -> bool {
    explicit.is_some() || env.contains_key(BEVY_HOST_ENV)
}

/// Resolve the Bevy workspace target directory used for the default capture
/// host, honoring `PSIV_BEVY_TARGET_DIR`, then `CARGO_TARGET_DIR`, then
/// `<repo_root>/bevy/target`.
pub fn resolve_bevy_target_dir(
    repo_root: &Path,
    env: &BTreeMap<String, String>,
) -> Result<PathBuf, String> {
    let raw = env
        .get(BEVY_TARGET_DIR_ENV)
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            env.get(CARGO_TARGET_DIR_ENV)
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
        });
    let dir = match raw {
        Some(value) => PathBuf::from(value),
        None => repo_root.join("bevy").join("target"),
    };
    std::path::absolute(&dir).map_err(|error| {
        format!(
            "cannot resolve Bevy target directory {}: {error}",
            dir.display()
        )
    })
}

/// Absolute path of a default Bevy binary under the resolved Bevy target directory.
pub fn default_bevy_bin_path(
    repo_root: &Path,
    env: &BTreeMap<String, String>,
    bin_name: &str,
) -> Result<PathBuf, String> {
    let target = resolve_bevy_target_dir(repo_root, env)?;
    Ok(target
        .join("debug")
        .join(format!("{bin_name}{}", std::env::consts::EXE_SUFFIX)))
}

/// Absolute path of the default `psiv-bevy-capture` binary under the
/// resolved Bevy target directory.
pub fn default_bevy_host_path(
    repo_root: &Path,
    env: &BTreeMap<String, String>,
) -> Result<PathBuf, String> {
    default_bevy_bin_path(repo_root, env, BEVY_CAPTURE_BINARY)
}

/// Planned Bevy workspace build for a default host executable.
pub(crate) struct DefaultBevyBuildPlan {
    pub(crate) cargo_bin: PathBuf,
    pub(crate) target_dir: PathBuf,
    pub(crate) manifest: PathBuf,
    pub(crate) bin_name: &'static str,
    pub(crate) host_path: PathBuf,
}

/// Resolve an explicit Bevy host (`--bevy-host` / `PSIV_BEVY_HOST`) or the
/// default `bevy/target/debug/<bin_name>` binary, planning an admitted build
/// unless `no_build` is set.
pub(crate) fn resolve_or_plan_bevy_host(
    root: &Path,
    explicit: Option<&Path>,
    env: &BTreeMap<String, String>,
    bin_name: &'static str,
    no_build: bool,
) -> Result<(PathBuf, Option<DefaultBevyBuildPlan>), String> {
    if has_explicit_bevy_host(explicit, env) {
        return Ok((resolve_bevy_host(explicit, env)?, None));
    }
    let default_host = default_bevy_bin_path(root, env, bin_name)?;
    if no_build {
        return require_executable_path(&default_host, "--bevy-host")
            .map(|host| (host, None))
            .map_err(|_| {
                format!(
                    "missing Bevy host {} (pass --bevy-host PATH or set {BEVY_HOST_ENV}, or omit --no-build to build {bin_name})",
                    default_host.display()
                )
            });
    }
    let manifest = root.join("bevy/Cargo.toml");
    if !manifest.is_file() {
        return Err(format!(
            "missing Cargo manifest {} (pass --bevy-host, --no-build, or --root)",
            manifest.display()
        ));
    }
    let cargo_bin = super::admission::resolve_tool(
        None,
        "cargo",
        "cargo",
        env.get("PATH").map(String::as_str),
    )?;
    let target_dir = resolve_bevy_target_dir(root, env)?;
    Ok((
        default_host.clone(),
        Some(DefaultBevyBuildPlan {
            cargo_bin,
            target_dir,
            manifest,
            bin_name,
            host_path: default_host,
        }),
    ))
}

/// Resolve and validate the explicit prebuilt Bevy host executable (`--bevy-host`
/// or `PSIV_BEVY_HOST`), returning an absolute executable path.
pub fn resolve_bevy_host(
    explicit: Option<&Path>,
    env: &BTreeMap<String, String>,
) -> Result<PathBuf, String> {
    let raw = match explicit {
        Some(path) => path.to_path_buf(),
        None => match env.get(BEVY_HOST_ENV) {
            Some(value) => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    return Err(format!("{BEVY_HOST_ENV} is set but empty"));
                }
                PathBuf::from(trimmed)
            }
            None => {
                return Err(format!(
                    "--backend bevy requires --bevy-host PATH (or {BEVY_HOST_ENV})"
                ));
            }
        },
    };
    let abs = std::path::absolute(&raw)
        .map_err(|error| format!("cannot absolutize --bevy-host {}: {error}", raw.display()))?;
    require_executable_path(&abs, "--bevy-host")
}

/// Resolve the repository's `runtime-pack` directory to a canonical absolute
/// UTF-8 directory path.
pub fn resolve_runtime_pack(repo_root: &Path) -> Result<PathBuf, String> {
    let pack = repo_root.join(RUNTIME_PACK_NAME);
    let canonical = fs::canonicalize(&pack)
        .map_err(|error| format!("missing runtime pack {}: {error}", pack.display()))?;
    let meta = fs::metadata(&canonical).map_err(|error| {
        format!(
            "cannot inspect runtime pack {}: {error}",
            canonical.display()
        )
    })?;
    if !meta.is_dir() {
        return Err(format!(
            "runtime pack {} is not a directory",
            pack.display()
        ));
    }
    let _ = path_utf8(&canonical, "runtime pack path")?;
    Ok(canonical)
}

/// Build the sanitized environment for one headless Bevy capture launch.
///
/// Strips inherited `PSIV_*` variables, display/GL
/// variables, and save/pack/slot/tape overrides, then applies the group's
/// isolated empty `PSIV_SAVE_DIR`, `PSIV_DEBUG_SHOT_SCHEDULE`, validated pair
/// selectors, and pinned `PSIV_RUNTIME_PACK`.
pub fn build_bevy_launch_env(
    inherited: &BTreeMap<String, String>,
    group_env: &BTreeMap<String, String>,
    saves: &Path,
    schedule: &Path,
    runtime_pack: &Path,
) -> Result<BTreeMap<String, String>, String> {
    if !saves.is_absolute() {
        return Err(format!(
            "save directory must be absolute: {}",
            saves.display()
        ));
    }
    if !schedule.is_absolute() {
        return Err(format!(
            "schedule path must be absolute: {}",
            schedule.display()
        ));
    }
    if !runtime_pack.is_absolute() {
        return Err(format!(
            "runtime pack path must be absolute: {}",
            runtime_pack.display()
        ));
    }
    let schedule_str = path_utf8(schedule, "schedule path")?;
    let mut env = live_planes_env(inherited, saves, runtime_pack)?;
    env.insert(
        "PSIV_DEBUG_SHOT_SCHEDULE".to_owned(),
        schedule_str.to_owned(),
    );
    for (key, value) in group_env {
        validate_clone_env_entry(key, value)?;
        env.insert(key.clone(), value.clone());
    }
    Ok(env)
}

/// Common headless environment. Each command adds only its own selectors.
pub(crate) fn live_planes_env(
    inherited: &BTreeMap<String, String>,
    saves: &Path,
    runtime_pack: &Path,
) -> Result<BTreeMap<String, String>, String> {
    let saves_str = path_utf8(saves, "save directory")?;
    let pack_str = path_utf8(runtime_pack, "runtime pack path")?;

    let mut env = BTreeMap::new();
    for (key, value) in inherited {
        if key.starts_with("WGPU_")
            || key.starts_with("PSIV_")
            || BEVY_STRIPPED_INHERITED_ENV_KEYS.contains(&key.as_str())
        {
            continue;
        }
        env.insert(key.clone(), value.clone());
    }
    env.insert("PSIV_SAVE_DIR".to_owned(), saves_str.to_owned());
    env.insert("PSIV_RUNTIME_PACK".to_owned(), pack_str.to_owned());
    Ok(env)
}

/// Capture a scheduled group and validate the images and host receipt.
pub fn capture_bevy_launch_group(
    request: &BevyLaunchRequest<'_>,
) -> Result<BevyGroupLaunchOutput, ExecutionError> {
    capture_bevy_launch_group_cancellable(request, None)
}

/// Execute one [`LaunchGroup`] against a prebuilt headless Bevy host while
/// cooperatively polling `cancel` and enforcing bounded launch timeouts.
pub fn capture_bevy_launch_group_cancellable(
    request: &BevyLaunchRequest<'_>,
    cancel: Option<&AtomicBool>,
) -> Result<BevyGroupLaunchOutput, ExecutionError> {
    capture_bevy_launch_group_with_supervision(request, None, CancelFlags::single(cancel))
}

/// Execute one [`LaunchGroup`] against a prebuilt headless Bevy host armed with
/// the optional Linux `PR_SET_PDEATHSIG(SIGTERM)` exec trampoline while
/// cooperatively polling `cancel` and enforcing bounded launch timeouts.
pub fn capture_bevy_launch_group_supervised(
    request: &BevyLaunchRequest<'_>,
    pdeathsig_trampoline: Option<&Path>,
    cancel: Option<&AtomicBool>,
) -> Result<BevyGroupLaunchOutput, ExecutionError> {
    capture_bevy_launch_group_with_supervision(
        request,
        pdeathsig_trampoline,
        CancelFlags::single(cancel),
    )
}

pub(crate) fn capture_bevy_launch_group_with_supervision(
    request: &BevyLaunchRequest<'_>,
    pdeathsig_trampoline: Option<&Path>,
    cancel: CancelFlags<'_>,
) -> Result<BevyGroupLaunchOutput, ExecutionError> {
    let group = request.group;
    if group.items.is_empty() {
        return Err(ExecutionError::Validation(format!(
            "launch group {:?} has no scheduled items",
            group.name
        )));
    }
    if cancel.is_cancelled() {
        return Err(ExecutionError::Interrupted("interrupted".to_owned()));
    }

    let abs_host = std::path::absolute(request.bevy_host).map_err(|error| ExecutionError::Io {
        path: Some(request.bevy_host.to_path_buf()),
        message: format!("cannot absolutize Bevy host path: {error}"),
    })?;
    require_executable_path(&abs_host, "--bevy-host").map_err(ExecutionError::Validation)?;
    if !request.runtime_pack.is_dir() {
        return Err(ExecutionError::Validation(format!(
            "runtime pack {} is not an accessible directory",
            request.runtime_pack.display()
        )));
    }

    let abs_receipt = receipt_directory(request.receipt, request.runtime_pack)?;
    let _ = path_utf8(&abs_receipt, "receipt directory").map_err(ExecutionError::Validation)?;

    let paths = group.paths(&abs_receipt);
    let schedule_path = paths.schedule;
    let host_receipt_path = abs_receipt.join(format!("{}-bevy-receipt.json", group.name));
    let saves_path = paths.saves;
    let run_log_path = paths.run_log;
    let schedule_entries = group.schedule_entries(&abs_receipt);

    for (path, label) in [
        (&schedule_path, "schedule path"),
        (&host_receipt_path, "host receipt path"),
        (&saves_path, "save directory"),
        (&run_log_path, "run log path"),
    ] {
        ensure_direct_child(&abs_receipt, path, label).map_err(ExecutionError::Validation)?;
    }
    evidence::check_schedule(&abs_receipt, &host_receipt_path, &schedule_entries)
        .map_err(ExecutionError::Validation)?;
    for entry in &schedule_entries {
        ensure_not_exists(&entry.shot, "capture shot path", &group.name)?;
        ensure_not_exists(&entry.state, "capture state path", &group.name)?;
    }
    ensure_not_exists(&host_receipt_path, "host receipt path", &group.name)?;
    ensure_not_exists(&schedule_path, "capture schedule path", &group.name)?;
    ensure_not_exists(&run_log_path, "run log path", &group.name)?;

    let schedule = group
        .schedule_bytes(&abs_receipt)
        .map_err(ExecutionError::Validation)?;
    File::create_new(&schedule_path)
        .and_then(|mut file| file.write_all(&schedule))
        .map_err(|error| ExecutionError::Io {
            path: Some(schedule_path.clone()),
            message: format!("cannot write capture schedule: {error}"),
        })?;

    prepare_private_fresh_saves_dir(&saves_path, &group.name)?;

    let full_env = build_bevy_launch_env(
        request.inherited_env,
        &group.env,
        &saves_path,
        &schedule_path,
        request.runtime_pack,
    )
    .map_err(ExecutionError::Validation)?;

    let rust_deadline = match request.timeout {
        LaunchTimeout::Scaled | LaunchTimeout::ScaledInProcess => {
            Duration::from_secs(group.timeout_s())
        }
        LaunchTimeout::Fixed(duration) => duration,
    };

    let run_stdout = File::create_new(&run_log_path).map_err(|error| ExecutionError::Io {
        path: Some(run_log_path.clone()),
        message: format!("cannot create launch run log: {error}"),
    })?;
    let run_stderr = run_stdout.try_clone().map_err(|error| ExecutionError::Io {
        path: Some(run_log_path.clone()),
        message: format!("cannot duplicate launch run log handle: {error}"),
    })?;

    if let Some(trampoline) = pdeathsig_trampoline {
        require_executable_path(trampoline, "pdeathsig trampoline")
            .map_err(ExecutionError::Validation)?;
    }
    let mut cmd = build_pdeathsig_command(pdeathsig_trampoline, &abs_host);
    cmd.arg("--receipt")
        .arg(&host_receipt_path)
        .env_clear()
        .envs(&full_env)
        .current_dir(&abs_receipt)
        .stdin(Stdio::null())
        .stdout(Stdio::from(run_stdout))
        .stderr(Stdio::from(run_stderr));

    let started = Instant::now();
    let mut child = spawn_retrying_etxtbsy(&mut cmd).map_err(|error| ExecutionError::Launch {
        group: group.name.clone(),
        message: format!("cannot start {}: {error}", abs_host.display()),
    })?;
    let (host_exit, timed_out) =
        match wait_cancellable_flags(&mut child, Some(rust_deadline), cancel, || true).map_err(
            |error| ExecutionError::Launch {
                group: group.name.clone(),
                message: format!("failed waiting for Bevy host process: {error}"),
            },
        )? {
            WaitOutcome::Exited(code) => (code, false),
            WaitOutcome::TimedOut => (TIMEOUT_EXIT_CODE, true),
            WaitOutcome::Interrupted => {
                return Err(ExecutionError::Interrupted("interrupted".to_owned()));
            }
        };
    let seconds = round_tenths(started.elapsed());

    let validation = if timed_out {
        Err(format!("Bevy host timed out (exit {host_exit})"))
    } else if host_exit != 0 {
        Err(format!("Bevy host exited {host_exit}"))
    } else {
        validate_launch(&abs_receipt, &host_receipt_path, group)
    };

    match validation {
        Ok(valid) => {
            let mut captures = BTreeMap::new();
            for (item, entry) in group.items.iter().zip(valid.captures) {
                captures.insert(
                    item.pair.clone(),
                    BevyPairCapture {
                        shot: entry.shot,
                        shot_file_sha256: Some(entry.shot_file_sha256),
                        rgb_sha256: Some(entry.rgb_sha256),
                        host_exit,
                        timed_out,
                        seconds,
                        group: group.name.clone(),
                        run_log: run_log_path.clone(),
                        host_receipt: host_receipt_path.clone(),
                        host_error: None,
                    },
                );
            }
            Ok(BevyGroupLaunchOutput {
                group: group.name.clone(),
                captures,
                host_exit,
                timed_out,
                seconds,
                run_log: run_log_path,
                host_receipt: host_receipt_path,
                adapter: Some(valid.adapter),
                readbacks: Some(valid.readbacks),
                evidence_sha256: Some(valid.evidence_sha256),
                host_error: None,
            })
        }
        Err(reason) => {
            let mut captures = BTreeMap::new();
            for (item, entry) in group.items.iter().zip(schedule_entries) {
                captures.insert(
                    item.pair.clone(),
                    BevyPairCapture {
                        shot: entry.shot,
                        shot_file_sha256: None,
                        rgb_sha256: None,
                        host_exit,
                        timed_out,
                        seconds,
                        group: group.name.clone(),
                        run_log: run_log_path.clone(),
                        host_receipt: host_receipt_path.clone(),
                        host_error: Some(reason.clone()),
                    },
                );
            }
            Ok(BevyGroupLaunchOutput {
                group: group.name.clone(),
                captures,
                host_exit,
                timed_out,
                seconds,
                run_log: run_log_path,
                host_receipt: host_receipt_path,
                adapter: None,
                readbacks: None,
                evidence_sha256: None,
                host_error: Some(reason),
            })
        }
    }
}

fn ensure_direct_child(dir: &Path, path: &Path, label: &str) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!("{label} must be absolute: {}", path.display()));
    }
    if path
        .components()
        .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
    {
        return Err(format!(
            "{label} must not contain relative segments: {}",
            path.display()
        ));
    }
    if path.parent() != Some(dir)
        || !matches!(path.components().next_back(), Some(Component::Normal(_)))
    {
        return Err(format!(
            "{label} {} must be a direct child of {}",
            path.display(),
            dir.display()
        ));
    }
    Ok(())
}

fn ensure_not_exists(path: &Path, label: &str, group: &str) -> Result<(), ExecutionError> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(ExecutionError::Launch {
            group: group.to_owned(),
            message: format!(
                "{label} {} already exists; Bevy launch requires a fresh path",
                path.display()
            ),
        }),
        Err(error) => Err(ExecutionError::Io {
            path: Some(path.to_path_buf()),
            message: format!("cannot inspect {label}: {error}"),
        }),
    }
}

pub(crate) fn prepare_private_fresh_saves_dir(
    saves: &Path,
    group: &str,
) -> Result<(), ExecutionError> {
    match fs::symlink_metadata(saves) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(saves)
                    .map_err(|create_err| ExecutionError::Io {
                        path: Some(saves.to_path_buf()),
                        message: format!("cannot create private save directory: {create_err}"),
                    })?;
                fs::set_permissions(saves, fs::Permissions::from_mode(0o700)).map_err(|err| {
                    ExecutionError::Io {
                        path: Some(saves.to_path_buf()),
                        message: format!("cannot set private permissions on save directory: {err}"),
                    }
                })?;
            }
            #[cfg(not(unix))]
            {
                fs::create_dir(saves).map_err(|create_err| ExecutionError::Io {
                    path: Some(saves.to_path_buf()),
                    message: format!("cannot create save directory: {create_err}"),
                })?;
            }
            Ok(())
        }
        Err(error) => Err(ExecutionError::Io {
            path: Some(saves.to_path_buf()),
            message: format!("cannot inspect save directory: {error}"),
        }),
        Ok(meta) if !meta.file_type().is_symlink() && meta.is_dir() => {
            let mut entries = fs::read_dir(saves).map_err(|error| ExecutionError::Io {
                path: Some(saves.to_path_buf()),
                message: format!("cannot inspect save directory: {error}"),
            })?;
            if entries.next().is_some() {
                return Err(ExecutionError::Launch {
                    group: group.to_owned(),
                    message: format!(
                        "save directory {} is not empty; certification launches require fresh saves",
                        saves.display()
                    ),
                });
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(saves, fs::Permissions::from_mode(0o700)).map_err(|err| {
                    ExecutionError::Io {
                        path: Some(saves.to_path_buf()),
                        message: format!("cannot set private permissions on save directory: {err}"),
                    }
                })?;
            }
            Ok(())
        }
        Ok(_) => Err(ExecutionError::Launch {
            group: group.to_owned(),
            message: format!(
                "save path {} exists and is not a regular directory",
                saves.display()
            ),
        }),
    }
}

fn path_utf8<'a>(path: &'a Path, label: &str) -> Result<&'a str, String> {
    path.to_str()
        .ok_or_else(|| format!("{label} is not UTF-8: {}", path.display()))
}

#[test]
fn bevy_only_inherits_selectors_from_the_certification_plan() {
    let env = BTreeMap::from([
        ("PSIV_DRIVER".into(), "stale".into()),
        ("PSIV_HEAVY_LOCK_HELD".into(), "parent".into()),
        ("PSIV_DEBUG_EVENT".into(), "stale".into()),
        ("VK_DRIVER_FILES".into(), "software".into()),
    ]);
    let temp = psiv_testkit::scratch_dir("bevy-selectors");
    let root = temp.path();
    let result = build_bevy_launch_env(
        &env,
        &BTreeMap::new(),
        &root.join("saves"),
        &root.join("schedule"),
        &root.join("pack"),
    )
    .unwrap();
    assert_eq!(result["VK_DRIVER_FILES"], "software");
    let inherited: Vec<_> = result
        .keys()
        .filter(|k| k.starts_with("PSIV_"))
        .map(String::as_str)
        .collect();
    assert_eq!(
        inherited,
        [
            "PSIV_DEBUG_SHOT_SCHEDULE",
            "PSIV_RUNTIME_PACK",
            "PSIV_SAVE_DIR"
        ]
    );
}
