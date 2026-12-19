//! Isolated Ending scene execution on the headless Bevy live-planes host,
//! oracle regeneration and pin checks, comparison/negative-control verdicts,
//! and atomic receipt publication (`#887`).

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime};

use psiv_oracle::host_binary::prepare_ending_verify_frame_dump;
use serde_json::{Value, json};

use super::bevy::{BevyHost, BevyLaunch};
use super::{DEFAULT_NATIVE_TIMEOUT_SECS, EndingScene};
use crate::certification::admission::{build_ending_frame_dump, host_config_for_repo};
use crate::certification::orchestrate::reap_descendants;
use crate::certification::provenance::{GitProvenance, utc_stamp};
use crate::certification::runner::{
    CompareBackend, ExecutionError, TIMEOUT_EXIT_CODE, compare_capture_cancellable,
    regenerate_oracle_with_command_cancellable, run_host_invocation_cancellable,
};
use crate::driver::{
    DEFAULT_CANCEL_GRACE, DEFAULT_TIMEOUT_GRACE, DriverRun, interruption_reason,
    validate_receipt_dir_available,
};
use crate::ending_shared::{Ending, Frame};
use crate::scan::Scan;

/// Typed failure surfaced by [`run_ending_scene`] and [`run_ending_with_plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndingError {
    /// Invalid configuration, missing or malformed preflight inputs (exit 2).
    Validation(String),
    /// Runtime error during oracle regeneration, Bevy host, comparison, or receipt I/O (exit 1).
    Runtime(String),
    /// Cooperative cancellation stopped the run and cleaned up descendants/resources.
    Interrupted(String),
}

// A stopped read carries no verdict about the files it could not finish.
pub(super) fn scanned<T, E: fmt::Display>(
    scan: Scan<'_>,
    result: Result<T, E>,
) -> Result<T, EndingError> {
    scan.check().map_err(EndingError::Interrupted)?;
    result.map_err(|error| EndingError::Runtime(error.to_string()))
}

fn execution_error(error: ExecutionError) -> EndingError {
    match error {
        ExecutionError::Interrupted(reason) => EndingError::Interrupted(reason),
        other => EndingError::Runtime(other.to_string()),
    }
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

/// Execution configuration for [`run_ending_scene`] and [`run_ending_with_plan`].
#[derive(Debug, Clone)]
pub struct EndingRunConfig {
    /// Repository root containing oracle core/tapes and verdict input files.
    pub repo_root: PathBuf,
    host: BevyHost,
    /// Explicit oracle host binary; when `None`, ensures and invokes the repo
    /// host directly in-process via `psiv_oracle::host_binary`.
    pub oracle_host: Option<PathBuf>,
    /// Optional wall-clock timeout for oracle frame regeneration.
    pub oracle_timeout: Option<Duration>,
    /// Wall-clock timeout for the native scene run (default: 1200 s).
    pub native_timeout: Duration,
    /// PNG comparison backend (`InProcess` `psiv_compare::compare` by default).
    pub compare: CompareBackend,
    /// Caller environment snapshot filtered for headless Bevy execution.
    pub inherited_env: BTreeMap<String, String>,
    /// When set on Linux, launches the host via `<exe> __exec-pdeathsig <ppid> --`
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
    /// Use a prebuilt Bevy live-planes host and the checkout's runtime pack.
    pub fn for_bevy(root: impl Into<PathBuf>, host: impl AsRef<Path>) -> Result<Self, String> {
        let root = root.into();
        let host = BevyHost::resolve(&root, Some(host.as_ref()), &BTreeMap::new())?;
        Ok(Self::with_host(root, host))
    }

    pub(super) fn with_host(repo_root: impl Into<PathBuf>, host: BevyHost) -> Self {
        Self {
            repo_root: repo_root.into(),
            host,
            oracle_host: None,
            oracle_timeout: None,
            native_timeout: Duration::from_secs(DEFAULT_NATIVE_TIMEOUT_SECS),
            compare: CompareBackend::InProcess,
            inherited_env: BTreeMap::new(),
            pdeathsig_self_exe: None,
            timeout_grace: DEFAULT_TIMEOUT_GRACE,
            cancel_grace: DEFAULT_CANCEL_GRACE,
            cancel: None,
        }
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

mod publication;

pub use publication::EndingOutcome;

/// Default receipt directory `<root>/build/ending-<scene>/<YYYYmmddTHHMMSSZ>`
#[must_use]
pub fn default_receipt_dir(root: &Path, scene: EndingScene, when: SystemTime) -> PathBuf {
    root.join("build")
        .join(format!("ending-{}", scene.as_str()))
        .join(utc_stamp(when))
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

/// Execute one Ending verification plan end to end on the headless Bevy host.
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

    let scan = Scan::UntilStop(config.cancel.as_deref());
    let expected_inputs = ending.input_identity(&config.repo_root, scan);
    scan.check().map_err(EndingError::Interrupted)?;
    let expected_inputs = expected_inputs.map_err(EndingError::Validation)?;
    let abs_receipt = std::path::absolute(receipt_dir).map_err(|error| {
        EndingError::Validation(format!(
            "cannot absolutize {}: {error}",
            receipt_dir.display()
        ))
    })?;
    validate_receipt_dir_available(&abs_receipt).map_err(EndingError::Validation)?;

    let launch = BevyLaunch::prepare(&config.host, &abs_receipt, scan)?;
    let output = publication::Directory::pin(&abs_receipt)?;
    let started = Instant::now();

    let oracle_dir = abs_receipt.join("oracle");
    fs::create_dir(&oracle_dir).map_err(|error| {
        EndingError::Runtime(format!("cannot create {}: {error}", oracle_dir.display()))
    })?;
    let oracle_handle = same_file::Handle::from_path(&oracle_dir)
        .map_err(|e| EndingError::Runtime(e.to_string()))?;
    let check_oracle = || -> Result<(), EndingError> {
        output.check()?;
        if !fs::symlink_metadata(&oracle_dir).is_ok_and(|m| m.is_dir())
            || !same_file::Handle::from_path(&oracle_dir).is_ok_and(|dir| dir == oracle_handle)
        {
            return Err(EndingError::Runtime(
                "ending oracle directory changed".into(),
            ));
        }
        scanned(scan, ending.check_oracle(&oracle_dir, scan))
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

    let mut live = launch.run(ending, config)?;
    let captures = live.rows.clone();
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
        .map_err(execution_error)?;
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
    .map_err(execution_error)?;

    let elapsed_s = round_hundredths(started.elapsed());
    let abs_receipt_str =
        path_utf8(&abs_receipt, "receipt directory").map_err(EndingError::Runtime)?;
    let repo_root_str =
        path_utf8(&config.repo_root, "source root").map_err(EndingError::Runtime)?;
    let git_json = serde_json::to_value(&provenance)
        .map_err(|error| EndingError::Runtime(format!("cannot encode git provenance: {error}")))?;
    let request = json!({
        "operation": format!("ending-{}", ending.kind),
        "backend": "bevy",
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
            "bevy": live.provenance.clone(),
        },
    });
    if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
        return Err(EndingError::Interrupted(reason));
    }
    reap_descendants();
    check_oracle()?;
    live.recheck(ending, &compared_digests)?;
    let comparisons_path = output.write_comparisons(&request)?;

    let receipt = scanned(
        scan,
        ending.verify_bevy(&request, &captures, live.provenance.clone(), scan),
    )?;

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

    output.publish(
        receipt,
        comparisons_path,
        config.cancel.as_deref(),
        Some(&mut live.launch),
    )
}

pub(super) fn require_fresh_outputs<P: Frame>(
    ending: &Ending<'_, P>,
    dir: &Path,
) -> Result<(), EndingError> {
    for pair in ending.pairs {
        let shot = dir.join(format!("{}.png", pair.label()));
        if fs::symlink_metadata(&shot).is_ok() {
            return Err(EndingError::Runtime(format!(
                "ending capture already exists: {}",
                shot.display()
            )));
        }
    }
    let captures = dir.join("captures.json");
    if fs::symlink_metadata(&captures).is_ok() {
        return Err(EndingError::Runtime(format!(
            "ending captures manifest already exists: {}",
            captures.display()
        )));
    }
    Ok(())
}

fn require_regular_file(path: &Path, label: &str) -> Result<(), EndingError> {
    let meta = fs::symlink_metadata(path).map_err(|error| {
        EndingError::Runtime(format!("missing {label} {}: {error}", path.display()))
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(EndingError::Runtime(format!(
            "{label} is not a regular file: {}",
            path.display()
        )));
    }
    Ok(())
}

fn path_utf8(path: &Path, label: &str) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{label} is not UTF-8: {}", path.display()))
}

fn round_hundredths(elapsed: Duration) -> f64 {
    (elapsed.as_secs_f64() * 100.0).round() / 100.0
}

pub(super) fn pretty_json_line(value: &Value) -> Result<String, EndingError> {
    let mut text = serde_json::to_string_pretty(value)
        .map_err(|error| EndingError::Runtime(format!("cannot serialize JSON: {error}")))?;
    text.push('\n');
    Ok(text)
}
