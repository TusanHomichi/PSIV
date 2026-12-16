//! Isolated Ending scene execution, oracle regeneration and pin checks, Xvfb
//! display leasing, supervised Godot execution, comparison/negative-control
//! verdicts, exit-leak scanning, and atomic receipt publication (`#887`).
//!
//! Reuses [`crate::ending_shared::Ending`], [`crate::certification`],
//! [`crate::godot`], [`crate::run_root`], [`crate::driver`],
//! [`crate::tape::runner`], and [`psiv_oracle::host_binary`] without
//! duplicating any verification rule or spawning Python.
//!
//! Supplying `--oracle-host` or `PSIV_ORACLE_HOST` invokes that explicit host
//! binary directly; otherwise [`run_ending_with_plan`] ensures and binds the
//! repo host in-process via
//! [`psiv_oracle::host_binary::prepare_ending_verify_frame_dump`].

use std::collections::BTreeMap;
use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime};

use psiv_oracle::host_binary::prepare_ending_verify_frame_dump;
use serde_json::{Value, json};

use super::bevy::{BevyHost, BevyLaunch, LiveEvidence};
use super::{DEFAULT_NATIVE_TIMEOUT_SECS, EndingScene};
use crate::certification::admission::{build_ending_frame_dump, host_config_for_repo};
#[cfg(target_os = "linux")]
use crate::certification::display::CANCEL_TERMINATE_GRACE;
use crate::certification::display::{DisplayMode, DisplayProvider, ModeDisplayProvider};
use crate::certification::flags::CertifyFlags;
use crate::certification::orchestrate::{RunRootGuard, reap_descendants};
use crate::certification::provenance::{
    GitProvenance, publish_cancellable, utc_stamp, write_json_atomic,
};
use crate::certification::runner::{
    CompareBackend, ExecutionError, ExitLeakBackend, TIMEOUT_EXIT_CODE,
    compare_capture_cancellable, regenerate_oracle_with_command_cancellable,
    run_host_invocation_cancellable, scan_exit_leaks_cancellable,
};
use crate::driver::{
    DEFAULT_CANCEL_GRACE, DEFAULT_TIMEOUT_GRACE, DriverRun, FrozenDriverGuard, interruption_reason,
    read_regular_driver, validate_receipt_dir_available,
};
use crate::ending_shared::{Ending, Frame};
use crate::godot::{GodotCommand, GodotCommandOptions, GodotExecutable, godot_command_for};
use crate::run_root::{BuildProfile, RunRoot, RunRootOptions, create_run_root};

/// Typed failure surfaced by [`run_ending_scene`] and [`run_ending_with_plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndingError {
    /// Invalid configuration, missing or malformed preflight inputs, or run-root refusal (exit 2).
    Validation(String),
    /// Runtime error during oracle regeneration, Xvfb, Godot, comparison, exit leaks, or receipt I/O (exit 1).
    Runtime(String),
    /// Cooperative cancellation stopped the run and cleaned up descendants/resources.
    Interrupted(String),
}

impl fmt::Display for EndingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(msg) | Self::Runtime(msg) | Self::Interrupted(msg) => {
                formatter.write_str(msg)
            }
        }
    }
}

impl Error for EndingError {}

#[derive(Debug, Clone)]
pub(super) enum EndingHost {
    Godot(GodotExecutable),
    Bevy(BevyHost),
}

/// Execution configuration for [`run_ending_scene`] and [`run_ending_with_plan`].
#[derive(Debug, Clone)]
pub struct EndingRunConfig {
    /// Repository root containing the Ending drivers, `.godot-version`, oracle
    /// core/tapes, and verdict input files.
    pub repo_root: PathBuf,
    host: EndingHost,
    /// Shared Xvfb and Godot capture flags from `tools/certify_flags.json`.
    pub flags: CertifyFlags,
    /// How the single native Godot launch acquires its X11 `DISPLAY`.
    pub display: DisplayMode,
    /// Explicit oracle host binary; when `None`, ensures and invokes the repo
    /// host directly in-process via `psiv_oracle::host_binary`.
    pub oracle_host: Option<PathBuf>,
    /// Optional wall-clock timeout for oracle frame regeneration.
    pub oracle_timeout: Option<Duration>,
    /// Wall-clock timeout for the native scene run (default: 1200 s).
    pub native_timeout: Duration,
    /// PNG comparison backend (`InProcess` `psiv_compare::compare` by default).
    pub compare: CompareBackend,
    /// Exit-leak scanner backend (`InProcess` `psiv_exit_leaks` by default).
    pub exit_leaks: ExitLeakBackend,
    /// Caller environment snapshot filtered by [`build_ending_env`].
    pub inherited_env: BTreeMap<String, String>,
    /// When set on Linux, launches Godot via `<exe> __exec-pdeathsig <ppid> --`
    /// so kernel `SIGTERM` is delivered if the parent verifier exits abruptly.
    pub pdeathsig_self_exe: Option<PathBuf>,
    /// Grace period between `SIGTERM` and `SIGKILL` on native run timeout.
    pub timeout_grace: Duration,
    /// Grace period between `SIGTERM` and `SIGKILL` on cancellation.
    pub cancel_grace: Duration,
    /// Optional cooperative cancellation flag polled during execution.
    pub cancel: Option<Arc<AtomicBool>>,
}

impl EndingRunConfig {
    /// Construct a default configuration using bundled `tools/certify_flags.json`,
    /// Xvfb display mode, in-process comparison and exit-leak scanning.
    /// Callers supply any inherited environment explicitly.
    pub fn new(repo_root: impl Into<PathBuf>, godot: GodotExecutable) -> Result<Self, String> {
        Self::with_host(repo_root, EndingHost::Godot(godot))
    }

    /// Use a prebuilt Bevy live-planes host and the checkout's runtime pack.
    pub fn for_bevy(root: impl Into<PathBuf>, host: impl AsRef<Path>) -> Result<Self, String> {
        let root = root.into();
        let host = BevyHost::resolve(&root, Some(host.as_ref()), &BTreeMap::new())?;
        Self::with_host(root, EndingHost::Bevy(host))
    }

    pub(super) fn with_host(
        repo_root: impl Into<PathBuf>,
        host: EndingHost,
    ) -> Result<Self, String> {
        let flags = CertifyFlags::bundled()?;
        let display = DisplayMode::xvfb(&flags);
        Ok(Self {
            repo_root: repo_root.into(),
            host,
            flags,
            display,
            oracle_host: None,
            oracle_timeout: None,
            native_timeout: Duration::from_secs(DEFAULT_NATIVE_TIMEOUT_SECS),
            compare: CompareBackend::InProcess,
            exit_leaks: ExitLeakBackend::InProcess,
            inherited_env: BTreeMap::new(),
            pdeathsig_self_exe: None,
            timeout_grace: DEFAULT_TIMEOUT_GRACE,
            cancel_grace: DEFAULT_CANCEL_GRACE,
            cancel: None,
        })
    }

    #[must_use]
    pub fn with_flags(mut self, flags: CertifyFlags) -> Self {
        self.flags = flags;
        self
    }

    #[must_use]
    pub fn with_display(mut self, display: DisplayMode) -> Self {
        self.display = display;
        self
    }

    #[must_use]
    pub fn with_oracle_host(mut self, host: impl Into<PathBuf>) -> Self {
        self.oracle_host = Some(host.into());
        self
    }

    #[must_use]
    pub fn with_oracle_timeout(mut self, timeout: Duration) -> Self {
        self.oracle_timeout = Some(timeout);
        self
    }

    #[must_use]
    pub fn with_native_timeout(mut self, timeout: Duration) -> Self {
        self.native_timeout = timeout;
        self
    }

    #[must_use]
    pub fn with_compare(mut self, backend: CompareBackend) -> Self {
        self.compare = backend;
        self
    }

    #[must_use]
    pub fn with_exit_leaks(mut self, backend: ExitLeakBackend) -> Self {
        self.exit_leaks = backend;
        self
    }

    #[must_use]
    pub fn with_inherited_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.inherited_env = env;
        self
    }

    #[must_use]
    pub fn with_pdeathsig_self_exe(mut self, exe: impl Into<PathBuf>) -> Self {
        self.pdeathsig_self_exe = Some(exe.into());
        self
    }

    #[must_use]
    pub fn with_timeout_grace(mut self, grace: Duration) -> Self {
        self.timeout_grace = grace;
        self
    }

    #[must_use]
    pub fn with_cancel_grace(mut self, grace: Duration) -> Self {
        self.cancel_grace = grace;
        self
    }

    #[must_use]
    pub fn with_cancel(mut self, cancel: Arc<AtomicBool>) -> Self {
        self.cancel = Some(cancel);
        self
    }
}

/// Completed Ending verification outcome with its persisted artifacts.
#[derive(Debug, Clone, PartialEq)]
pub struct EndingOutcome {
    pub receipt: Value,
    pub receipt_path: PathBuf,
    pub comparisons_path: PathBuf,
}

fn interrupt_receipt(receipt: &mut Value, reason: String) {
    receipt["pass"] = Value::Bool(false);
    receipt["interrupted"] = Value::String(reason);
}

fn write_result(dir: &Path, receipt: &Value) -> Result<PathBuf, EndingError> {
    let payload = pretty_json_line(receipt)?;
    write_json_atomic(dir, "receipt.json", &payload).map_err(EndingError::Runtime)
}

impl EndingOutcome {
    /// A stop during cleanup or CLI output still invalidates the verdict.
    pub(super) fn interrupt(&mut self, reason: String) -> Result<(), EndingError> {
        interrupt_receipt(&mut self.receipt, reason);
        let dir = self
            .receipt_path
            .parent()
            .ok_or_else(|| EndingError::Runtime("missing ending receipt directory".into()))?;
        write_result(dir, &self.receipt).map(|_| ())
    }
}

/// Default receipt directory `<root>/build/ending-<scene>/<YYYYmmddTHHMMSSZ>`
#[must_use]
pub fn default_receipt_dir(root: &Path, scene: EndingScene, when: SystemTime) -> PathBuf {
    root.join("build")
        .join(format!("ending-{}", scene.as_str()))
        .join(utc_stamp(when))
}

/// Build the neutralized environment for an Ending scene Godot launch.
///
/// Strips caller `PSIV_*` variables and `XAUTHORITY` so ambient debug/display/user
/// settings cannot perturb captured frames, then sets the Ending fixture and
/// isolated run-root/save/display variables.
pub fn build_ending_env(
    inherited_env: &BTreeMap<String, String>,
    output_env: &str,
    output_dir: &Path,
    saves_dir: &Path,
    runtime_pack: &Path,
    display: &str,
) -> Result<BTreeMap<String, String>, String> {
    let output_str = path_utf8(output_dir, "output directory")?;
    let saves_str = path_utf8(saves_dir, "saves directory")?;
    let pack_str = path_utf8(runtime_pack, "runtime pack")?;

    let mut env: BTreeMap<String, String> = inherited_env
        .iter()
        .filter(|(key, _)| !key.starts_with("PSIV_") && key.as_str() != "XAUTHORITY")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    env.insert("PSIV_DEBUG_EVENT".to_owned(), "0x8021".to_owned());
    env.insert("PSIV_DEBUG_ROUTE".to_owned(), "1".to_owned());
    env.insert("PSIV_DEBUG_SCENE_TICKS".to_owned(), "1".to_owned());
    env.insert("PSIV_SAVE_DIR".to_owned(), saves_str);
    env.insert("PSIV_RUNTIME_PACK".to_owned(), pack_str);
    env.insert("LIBGL_ALWAYS_SOFTWARE".to_owned(), "1".to_owned());
    env.insert("DISPLAY".to_owned(), display.to_owned());
    env.insert(output_env.to_owned(), output_str);
    Ok(env)
}

/// Construct the Godot command bound to `run_root` for an Ending scene launch.
pub fn build_ending_godot_command(
    run_root: &RunRoot,
    godot: GodotExecutable,
    flags: &CertifyFlags,
    godot_log: &Path,
    quit_after: u64,
    driver_script: &Path,
) -> Result<GodotCommand, EndingError> {
    let mut args: Vec<OsString> = Vec::with_capacity(flags.godot_flags.len() + 6);
    args.push(OsString::from("--log-file"));
    args.push(godot_log.as_os_str().to_os_string());
    args.extend(flags.godot_flags.iter().map(OsString::from));
    args.push(OsString::from("--quit-after"));
    args.push(OsString::from(quit_after.to_string()));
    args.push(OsString::from("--script"));
    args.push(driver_script.as_os_str().to_os_string());
    let options = GodotCommandOptions::new().with_args(args);
    godot_command_for(run_root, godot, &options)
        .map_err(|error| EndingError::Validation(error.to_string()))
}

/// Run the production `EndingScene::Staff` or `EndingScene::Credits` plan.
pub fn run_ending_scene(
    scene: EndingScene,
    receipt_dir: &Path,
    provenance: GitProvenance,
    config: &EndingRunConfig,
) -> Result<EndingOutcome, EndingError> {
    match scene {
        EndingScene::Staff => {
            run_ending_with_plan(&crate::ending_staff::STAFF, receipt_dir, provenance, config)
        }
        EndingScene::Credits => run_ending_with_plan(
            &crate::ending_credits::CREDITS,
            receipt_dir,
            provenance,
            config,
        ),
    }
}

/// Execute one Ending verification plan end to end:
/// 1. Freeze the driver script and validate the fresh receipt directory.
/// 2. Regenerate oracle frames into `<receipt_dir>/oracle` and verify every
///    pinned SHA-256 before launching Godot.
/// 3. Create an isolated run root and fresh empty save directory, acquire an
///    Xvfb or configured X11 display lease, and run Godot under process-group
///    and `PR_SET_PDEATHSIG` supervision.
/// 4. Release the display lease, frozen driver, and run root on every path.
/// 5. Scan exit leaks, validate `captures.json`, compare every pair and the
///    negative control over the scene's region while re-checking pinned oracle
///    bytes, publish `comparisons.json` atomically, run the shared
///    [`Ending::verify`] contract (checking capture digest continuity), and
///    publish `receipt.json` atomically.
pub fn run_ending_with_plan<P: Frame>(
    ending: &Ending<'_, P>,
    receipt_dir: &Path,
    provenance: GitProvenance,
    config: &EndingRunConfig,
) -> Result<EndingOutcome, EndingError> {
    if config.native_timeout.is_zero() {
        return Err(EndingError::Validation(
            "native timeout must be positive".to_owned(),
        ));
    }
    let region = ending.compare_region().map_err(EndingError::Validation)?;
    let frames = ending.oracle_frames();
    let recipe = ending.recipe(&frames).map_err(EndingError::Validation)?;
    let control_digest = ending
        .control_oracle_digest()
        .map_err(EndingError::Validation)?;

    if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
        return Err(EndingError::Interrupted(reason));
    }

    let expected_inputs = ending
        .input_identity(&config.repo_root)
        .map_err(EndingError::Validation)?;
    let abs_receipt = std::path::absolute(receipt_dir).map_err(|error| {
        EndingError::Validation(format!(
            "cannot absolutize {}: {error}",
            receipt_dir.display()
        ))
    })?;
    validate_receipt_dir_available(&abs_receipt).map_err(EndingError::Validation)?;

    let launch = match &config.host {
        EndingHost::Godot(executable) => Launch::Godot(Box::new(GodotLaunch::prepare(
            ending,
            config,
            executable,
            &abs_receipt,
        )?)),
        EndingHost::Bevy(host) => Launch::Bevy(Box::new(BevyLaunch::prepare(
            host,
            &abs_receipt,
            crate::scan::Scan::UntilStop(config.cancel.as_deref()),
        )?)),
    };
    let started = Instant::now();

    // Step 1: Regenerate oracle frames into <output>/oracle/ and verify pins
    // before creating a run root or starting Xvfb / Godot.
    let oracle_dir = abs_receipt.join("oracle");
    fs::create_dir(&oracle_dir).map_err(|error| {
        EndingError::Runtime(format!("cannot create {}: {error}", oracle_dir.display()))
    })?;
    let oracle_handle = same_file::Handle::from_path(&oracle_dir)
        .map_err(|e| EndingError::Runtime(e.to_string()))?;
    let check_oracle = || -> Result<(), EndingError> {
        if !fs::symlink_metadata(&oracle_dir).is_ok_and(|m| m.is_dir())
            || !same_file::Handle::from_path(&oracle_dir).is_ok_and(|dir| dir == oracle_handle)
        {
            return Err(EndingError::Runtime(
                "ending oracle directory changed".into(),
            ));
        }
        ending
            .oracle_identity(&oracle_dir)
            .map_err(EndingError::Runtime)
    };
    let oracle_log = abs_receipt.join("oracle.log");
    let oracle_result = match &config.oracle_host {
        Some(path) => {
            let first_frame = oracle_dir.join(format!("frame_{}.png", frames[0]));
            regenerate_oracle_with_command_cancellable(
                path,
                &config.repo_root,
                config.oracle_timeout,
                &recipe,
                &first_frame,
                &oracle_log,
                config.cancel.as_deref(),
            )
        }
        None => {
            if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
                reap_descendants();
                return Err(EndingError::Interrupted(reason));
            }
            let host_config = host_config_for_repo(&config.repo_root, &config.inherited_env);
            let request = build_ending_frame_dump(&config.repo_root, &recipe, &oracle_dir)
                .map_err(EndingError::Validation)?;
            match prepare_ending_verify_frame_dump(&host_config, &request) {
                Ok(invocation) => run_host_invocation_cancellable(
                    &invocation,
                    &config.repo_root,
                    config.oracle_timeout,
                    &oracle_log,
                    config.cancel.as_deref(),
                ),
                Err(error) => Err(error.to_string()),
            }
        }
    };
    let oracle_code = match oracle_result {
        Ok(code) => code,
        Err(error) => {
            reap_descendants();
            if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
                return Err(EndingError::Interrupted(reason));
            }
            return Err(EndingError::Runtime(error));
        }
    };
    reap_descendants();
    if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
        return Err(EndingError::Interrupted(reason));
    }
    if oracle_code != 0 {
        return Err(EndingError::Runtime(format!(
            "exit {oracle_code}: {}",
            oracle_log.display()
        )));
    }
    check_oracle()?;

    if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
        return Err(EndingError::Interrupted(reason));
    }

    let (captures, evidence) = match launch {
        Launch::Godot(launch) => launch.run(ending, config, &abs_receipt)?,
        Launch::Bevy(launch) => {
            let evidence = launch.run(ending, config)?;
            (evidence.rows.clone(), Evidence::Bevy(evidence))
        }
    };
    check_oracle()?;
    let capture_rows = captures
        .as_array()
        .ok_or_else(|| EndingError::Runtime("captures.json must be an array".to_owned()))?;

    let mut comparisons = Vec::with_capacity(ending.pairs.len());
    let mut compared_digests = Vec::with_capacity(ending.pairs.len());
    for (native, pair) in capture_rows.iter().zip(ending.pairs) {
        let shot = abs_receipt.join(format!("{}.png", pair.label()));
        require_regular_file(&shot, "native capture")?;
        let oracle_frame = oracle_dir.join(format!("frame_{}.png", pair.frame()));
        let cmp = compare_capture_cancellable(
            &config.compare,
            &shot,
            &oracle_frame,
            pair.digest(),
            Some(region),
            config.cancel.as_deref(),
        )
        .map_err(|error| EndingError::Runtime(error.to_string()))?;
        compared_digests.push(cmp.capture_sha256);
        comparisons.push(json!({
            "label": native["label"],
            "rmse": cmp.rmse,
            "comparison": cmp.report,
        }));
    }

    let control_index = ending
        .pairs
        .iter()
        .position(|pair| pair.label() == ending.control_label)
        .ok_or_else(|| {
            EndingError::Validation("control shot is not in the primary comparisons".into())
        })?;
    let control_shot = abs_receipt.join(format!("{}.png", ending.control_label));
    require_regular_file(&control_shot, "negative-control capture")?;
    let control_oracle = oracle_dir.join(format!("frame_{}.png", ending.control_frame));
    let control_cmp = compare_capture_cancellable(
        &config.compare,
        &control_shot,
        &control_oracle,
        control_digest,
        Some(region),
        config.cancel.as_deref(),
    )
    .map_err(|error| EndingError::Runtime(error.to_string()))?;

    let elapsed_s = round_hundredths(started.elapsed());
    let abs_receipt_str =
        path_utf8(&abs_receipt, "receipt directory").map_err(EndingError::Runtime)?;
    let repo_root_str =
        path_utf8(&config.repo_root, "source root").map_err(EndingError::Runtime)?;
    let git_json = serde_json::to_value(&provenance)
        .map_err(|error| EndingError::Runtime(format!("cannot encode git provenance: {error}")))?;
    let mut request = json!({
        "operation": format!("ending-{}", ending.kind),
        "directory": abs_receipt_str,
        "root": repo_root_str,
        "comparisons": comparisons,
        "negative_control": {
            "rmse": control_cmp.rmse,
            "comparison": control_cmp.report,
        },
        "metadata": {
            "git": git_json,
            "elapsed_s": elapsed_s,
        },
    });
    if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
        return Err(EndingError::Interrupted(reason));
    }
    // A comparison helper may have left descendants or changed a file.
    reap_descendants();
    check_oracle()?;
    match &evidence {
        Evidence::Godot { run_root, leaks } => {
            request["exit_leaks"] = json!(leaks);
            request["metadata"]["run_root"] = run_root.clone();
        }
        Evidence::Bevy(live) => {
            live.recheck(ending, &compared_digests)?;
            request["backend"] = json!("bevy");
            request["metadata"]["bevy"] = live.provenance.clone();
        }
    }
    let comparisons_payload = pretty_json_line(&request)?;
    let comparisons_path =
        write_json_atomic(&abs_receipt, "comparisons.json", &comparisons_payload)
            .map_err(EndingError::Runtime)?;

    let mut receipt = match &evidence {
        Evidence::Godot { .. } => ending.verify(&request),
        Evidence::Bevy(live) => ending.verify_bevy(&request, &captures, live.provenance.clone()),
    }
    .map_err(EndingError::Runtime)?;

    if receipt["inputs"] != expected_inputs {
        return Err(EndingError::Runtime(
            "ending inputs changed during verification".into(),
        ));
    }
    let results = receipt["results"]
        .as_array()
        .filter(|rows| rows.len() == ending.pairs.len() && rows.len() == compared_digests.len())
        .ok_or_else(|| EndingError::Runtime("incomplete ending comparison results".into()))?;
    for (row, expected_sha) in results.iter().zip(&compared_digests) {
        if row["capture_sha256"].as_str() != Some(expected_sha.as_str()) {
            return Err(EndingError::Runtime(format!(
                "capture {} changed between comparison and receipt",
                row["label"]
            )));
        }
    }
    if control_cmp.capture_sha256 != compared_digests[control_index] {
        return Err(EndingError::Runtime(
            "negative control used a different capture".into(),
        ));
    }

    let receipt_path = publish_cancellable(
        &mut receipt,
        || interruption_reason(config.cancel.as_deref()),
        interrupt_receipt,
        |report| {
            if let Evidence::Bevy(live) = &evidence {
                live.check_destination()?;
            }
            let published = write_result(&abs_receipt, report)?;
            if let Evidence::Bevy(live) = &evidence {
                live.mark_published();
            }
            Ok(published)
        },
    )?;
    if let Some(reason) = receipt["interrupted"].as_str() {
        return Err(EndingError::Interrupted(reason.to_owned()));
    }

    Ok(EndingOutcome {
        receipt,
        receipt_path,
        comparisons_path,
    })
}

enum Launch<'a> {
    Godot(Box<GodotLaunch<'a>>),
    Bevy(Box<BevyLaunch<'a>>),
}

enum Evidence<'a> {
    Godot { run_root: Value, leaks: Vec<String> },
    Bevy(Box<LiveEvidence<'a>>),
}

impl EndingRunConfig {
    pub(super) fn driver(&self) -> DriverRun<'_> {
        DriverRun {
            root: &self.repo_root,
            pdeathsig_self_exe: self.pdeathsig_self_exe.as_deref(),
            cancel: self.cancel.as_deref(),
            timeout: self.native_timeout,
            timeout_grace: self.timeout_grace,
            cancel_grace: self.cancel_grace,
        }
    }

    pub(super) fn check_exit(
        &self,
        exec: &crate::driver::DriverResult,
        native_log: &Path,
    ) -> Result<(), EndingError> {
        if exec.status.is_none() {
            return Err(EndingError::Runtime(format!(
                "exit {TIMEOUT_EXIT_CODE} (timed out after {} s): {}",
                self.native_timeout.as_secs(),
                native_log.display()
            )));
        }
        if exec.exit_code() != 0 {
            return Err(EndingError::Runtime(format!(
                "exit {}: {}",
                exec.exit_code(),
                native_log.display()
            )));
        }

        Ok(())
    }
}

pub(super) fn require_fresh_outputs<P: Frame>(
    ending: &Ending<'_, P>,
    abs_receipt: &Path,
) -> Result<(), EndingError> {
    // The oracle and the display helper have already run in this directory.
    // The selected host must be the first producer of every native capture.
    for path in std::iter::once(abs_receipt.join("captures.json")).chain(
        ending
            .pairs
            .iter()
            .map(|p| abs_receipt.join(format!("{}.png", p.label()))),
    ) {
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(EndingError::Runtime(format!(
                    "cannot inspect {}: {error}",
                    path.display()
                )));
            }
            Ok(_) => {
                return Err(EndingError::Runtime(format!(
                    "native output already exists: {}",
                    path.display()
                )));
            }
        }
    }

    Ok(())
}

struct GodotLaunch<'a> {
    executable: &'a GodotExecutable,
    display_provider: ModeDisplayProvider,
    driver_guard: FrozenDriverGuard,
}

impl<'a> GodotLaunch<'a> {
    fn prepare<P: Frame>(
        ending: &Ending<'_, P>,
        config: &EndingRunConfig,
        executable: &'a GodotExecutable,
        abs_receipt: &Path,
    ) -> Result<Self, EndingError> {
        let driver_source = config.repo_root.join(ending.driver);
        let driver_bytes = read_regular_driver(&driver_source).map_err(EndingError::Validation)?;
        let driver_name = Path::new(ending.driver)
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                EndingError::Validation(format!("invalid driver path {}", ending.driver))
            })?;

        // Validate display configuration before creating directories or running oracle.
        let mut display_provider =
            ModeDisplayProvider::new(config.display.clone(), 1).map_err(|error| match error {
                ExecutionError::Validation(msg) => EndingError::Validation(msg),
                other => EndingError::Runtime(other.to_string()),
            })?;
        if let Some(flag) = &config.cancel {
            display_provider = display_provider.with_cancel(Arc::clone(flag));
        }

        if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
            return Err(EndingError::Interrupted(reason));
        }

        fs::create_dir_all(abs_receipt).map_err(|error| {
            EndingError::Runtime(format!("cannot create {}: {error}", abs_receipt.display()))
        })?;
        let driver_guard = FrozenDriverGuard::snapshot(abs_receipt, driver_name, &driver_bytes)
            .map_err(EndingError::Runtime)?;

        Ok(Self {
            executable,
            display_provider,
            driver_guard,
        })
    }

    fn run<P: Frame>(
        self,
        ending: &Ending<'_, P>,
        config: &EndingRunConfig,
        abs_receipt: &Path,
    ) -> Result<(Value, Evidence<'a>), EndingError> {
        let Self {
            mut display_provider,
            driver_guard,
            ..
        } = self;
        // Step 2: Run the native Ending scene inside an isolated run root on its
        // own display lease, cleaning up display, frozen driver, and run root on
        // every exit path.
        let run_root = create_run_root(
            &abs_receipt.join("run-root"),
            &RunRootOptions::new(&config.repo_root).with_profile(BuildProfile::Debug),
        )
        .map_err(|error| EndingError::Validation(error.to_string()))?;
        let run_root_guard = RunRootGuard::new(&run_root);
        let run_root_record = run_root.record.clone();

        let saves = abs_receipt.join("saves");
        fs::create_dir(&saves).map_err(|error| {
            EndingError::Runtime(format!("cannot create {}: {error}", saves.display()))
        })?;
        let godot_log = abs_receipt.join("godot.log");
        let native_log = abs_receipt.join("native.log");
        let xvfb_log = abs_receipt.join("xvfb.log");

        let mut display_lease = match display_provider.acquire(0, &xvfb_log) {
            Ok(lease) => lease,
            Err(ExecutionError::Interrupted(reason)) => {
                reap_descendants();
                driver_guard.remove_now();
                let _ = run_root_guard.release_now();
                return Err(EndingError::Interrupted(reason));
            }
            Err(ExecutionError::Validation(msg)) => {
                reap_descendants();
                driver_guard.remove_now();
                let _ = run_root_guard.release_now();
                return Err(EndingError::Validation(msg));
            }
            Err(error) => {
                reap_descendants();
                driver_guard.remove_now();
                let _ = run_root_guard.release_now();
                return Err(EndingError::Runtime(error.to_string()));
            }
        };

        let env = match build_ending_env(
            &config.inherited_env,
            ending.output_env,
            abs_receipt,
            &saves,
            &run_root.pack(),
            display_lease.display(),
        ) {
            Ok(env) => env,
            Err(error) => {
                drop(display_lease);
                reap_descendants();
                driver_guard.remove_now();
                let _ = run_root_guard.release_now();
                return Err(EndingError::Validation(error));
            }
        };
        let godot_cmd = match build_ending_godot_command(
            &run_root,
            self.executable.clone(),
            &config.flags,
            &godot_log,
            ending.quit_after,
            driver_guard.script_path(),
        ) {
            Ok(cmd) => cmd,
            Err(error) => {
                drop(display_lease);
                reap_descendants();
                driver_guard.remove_now();
                let _ = run_root_guard.release_now();
                return Err(error);
            }
        };

        require_fresh_outputs(ending, abs_receipt)?;

        let exec_result = config
            .driver()
            .run(&godot_cmd, &env, &native_log, |_| {})
            .map_err(EndingError::Runtime);

        let exec_interrupted = exec_result
            .as_ref()
            .ok()
            .and_then(|exec| exec.interrupted.clone())
            .or_else(|| interruption_reason(config.cancel.as_deref()));

        #[cfg(target_os = "linux")]
        if exec_interrupted.is_some() {
            display_lease.cap_terminate_timeout(CANCEL_TERMINATE_GRACE);
        }
        drop(display_lease);
        reap_descendants();
        driver_guard.remove_now();

        if let Some(reason) = exec_interrupted {
            let _ = run_root_guard.release_now();
            return Err(EndingError::Interrupted(reason));
        }

        run_root_guard
            .release_now()
            .map_err(|error| EndingError::Runtime(format!("cannot release run root: {error}")))?;

        let exec = exec_result?;
        config.check_exit(&exec, &native_log)?;

        // Only the Godot driver has an exit-leak log.
        let leaks = scan_exit_leaks_cancellable(
            &config.exit_leaks,
            &native_log,
            &godot_log,
            config.cancel.as_deref(),
        )
        .map_err(|error| EndingError::Runtime(error.to_string()))?;

        require_regular_file(&abs_receipt.join("captures.json"), "captures.json")?;
        let captures = ending
            .observations(abs_receipt)
            .map_err(EndingError::Runtime)?;
        let run_root = run_root_record.to_json().map_err(|error| {
            EndingError::Runtime(format!("cannot encode run_root record: {error}"))
        })?;
        Ok((captures, Evidence::Godot { run_root, leaks }))
    }
}

fn require_regular_file(path: &Path, label: &str) -> Result<(), EndingError> {
    let meta = fs::symlink_metadata(path).map_err(|error| {
        EndingError::Runtime(format!(
            "cannot inspect {label} {}: {error}",
            path.display()
        ))
    })?;
    if meta.file_type().is_symlink() {
        return Err(EndingError::Runtime(format!(
            "refusing symbolic link {label} {}",
            path.display()
        )));
    }
    if !meta.is_file() {
        return Err(EndingError::Runtime(format!(
            "{label} {} is not a regular file",
            path.display()
        )));
    }
    Ok(())
}

fn path_utf8(path: &Path, label: &str) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{label} is not valid UTF-8: {}", path.display()))
}

fn pretty_json_line(value: &Value) -> Result<String, EndingError> {
    let mut text = serde_json::to_string_pretty(value)
        .map_err(|error| EndingError::Runtime(format!("cannot serialize JSON: {error}")))?;
    text.push('\n');
    Ok(text)
}

fn round_hundredths(elapsed: Duration) -> f64 {
    (elapsed.as_secs_f64() * 100.0).round() / 100.0
}
