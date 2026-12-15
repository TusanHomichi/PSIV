//! Isolated flash-attack case execution, frozen inputs, process-group
//! supervision, exit-leak checking, and atomic receipt publication (`#887`).
//!
//! Reuses [`crate::run_root`], [`crate::godot`], [`crate::certification`], and
//! [`crate::tape`] without duplicating run-root, Godot argv, supervision, or
//! exit-leak logic.

use std::collections::BTreeMap;
use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use crate::certification::display::{spawn_retrying_etxtbsy, status_exit_code};
use crate::certification::orchestrate::{RunRootGuard, reap_descendants};
use crate::certification::provenance::{GitProvenance, publish_cancellable};
use crate::certification::runner::{
    ExitLeakBackend, TIMEOUT_EXIT_CODE, round_tenths, scan_exit_leaks_cancellable,
};
use crate::godot::{GodotCommand, GodotCommandOptions, GodotExecutable, godot_command_for};
use crate::run_root::{BuildProfile, RunRoot, RunRootOptions, create_run_root};
use crate::tape::env::HEADLESS_GODOT_FLAGS;
use crate::tape::evidence::read_json_report;
use crate::tape::process::{ProcessGroupGuard, build_supervised_command, terminate_process_group};
use crate::tape::runner::{
    DEFAULT_CANCEL_GRACE, DEFAULT_TIMEOUT_GRACE, interrupted_exit_code, interruption_reason,
};

use super::verdict::{
    CaseVerdict, FlashAttackCase, FlashAttackReceipt, build_case_env, flash_attack_count,
    load_receipt_enemy_ids, verdict, write_receipt,
};
use super::{
    DEFAULT_ATTACKS, DEFAULT_CASE_TIMEOUT_SECS, DRIVER_RELATIVE_PATH, RECEIPTS_RELATIVE_PATH,
};

const POLL_STEP: Duration = Duration::from_millis(20);

/// Typed failure surfaced by [`run_flash_attack_cases`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlashAttackError {
    /// Invalid arguments, missing or malformed inputs, or run-root refusal (exit 2).
    Validation(String),
    /// Runtime error spawning/polling Godot, releasing the run root, or writing receipt (exit 1).
    Runtime(String),
    /// Cooperative cancellation stopped the run before receipt setup completed.
    Interrupted(String),
}

impl fmt::Display for FlashAttackError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(msg) | Self::Runtime(msg) | Self::Interrupted(msg) => {
                formatter.write_str(msg)
            }
        }
    }
}

impl Error for FlashAttackError {}

/// Execution configuration for [`run_flash_attack_cases`].
#[derive(Debug, Clone)]
pub struct FlashAttackRunConfig {
    /// Repository root containing `tools/native/native_flash_attack.gd`,
    /// `oracle/fixtures/battle_animation_remainder.json`, and `.godot-version`.
    pub repo_root: PathBuf,
    /// Resolved, version-checked Godot executable.
    pub godot: GodotExecutable,
    /// Required flash attacks per case (default: [`DEFAULT_ATTACKS`]).
    pub attacks: usize,
    /// Wall-clock timeout budget per case (default: 300 s).
    pub case_timeout: Duration,
    /// Exit-leak scanner backend (`InProcess` `psiv_exit_leaks` by default).
    pub exit_leaks: ExitLeakBackend,
    /// Caller environment snapshot filtered per case by [`build_case_env`].
    pub inherited_env: BTreeMap<String, String>,
    /// When set on Linux, launches Godot via `<exe> __exec-pdeathsig <ppid> --`
    /// so kernel `SIGTERM` is delivered if the parent verifier exits abruptly.
    pub pdeathsig_self_exe: Option<PathBuf>,
    /// Grace period between `SIGTERM` and `SIGKILL` on case timeout.
    pub timeout_grace: Duration,
    /// Grace period between `SIGTERM` and `SIGKILL` on cancellation.
    pub cancel_grace: Duration,
    /// Optional cooperative cancellation flag polled during execution.
    pub cancel: Option<Arc<AtomicBool>>,
}

impl FlashAttackRunConfig {
    /// Construct a default configuration using in-process exit-leak scanning
    /// and no inherited environment until explicitly provided.
    #[must_use]
    pub fn new(repo_root: impl Into<PathBuf>, godot: GodotExecutable) -> Self {
        Self {
            repo_root: repo_root.into(),
            godot,
            attacks: DEFAULT_ATTACKS,
            case_timeout: Duration::from_secs(DEFAULT_CASE_TIMEOUT_SECS),
            exit_leaks: ExitLeakBackend::InProcess,
            inherited_env: BTreeMap::new(),
            pdeathsig_self_exe: None,
            timeout_grace: DEFAULT_TIMEOUT_GRACE,
            cancel_grace: DEFAULT_CANCEL_GRACE,
            cancel: None,
        }
    }

    #[must_use]
    pub fn with_attacks(mut self, attacks: usize) -> Self {
        self.attacks = attacks;
        self
    }

    #[must_use]
    pub fn with_case_timeout(mut self, timeout: Duration) -> Self {
        self.case_timeout = timeout;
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

/// Completed flash-attack verification outcome with its persisted receipt.
#[derive(Debug, Clone, PartialEq)]
pub struct FlashAttackOutcome {
    pub receipt: FlashAttackReceipt,
    pub receipt_path: PathBuf,
    pub interrupted: Option<String>,
}

impl FlashAttackOutcome {
    /// Whether the run completed without interruption and every case passed.
    #[must_use]
    pub fn all_passed(&self) -> bool {
        self.interrupted.is_none() && self.receipt.all_passed()
    }
}

/// Construct the headless Godot command bound to `run_root` for one case.
pub fn build_flash_godot_command(
    run_root: &RunRoot,
    godot: GodotExecutable,
    godot_log: &Path,
    driver_script: &Path,
) -> Result<GodotCommand, FlashAttackError> {
    let mut args: Vec<OsString> = HEADLESS_GODOT_FLAGS.iter().map(OsString::from).collect();
    args.push(OsString::from("--log-file"));
    args.push(godot_log.as_os_str().to_os_string());
    args.push(OsString::from("--script"));
    args.push(driver_script.as_os_str().to_os_string());
    let options = GodotCommandOptions::new().with_args(args);
    godot_command_for(run_root, godot, &options)
        .map_err(|error| FlashAttackError::Validation(error.to_string()))
}

/// Verify that `driver_path` is a regular file (never a symlink) and return its bytes.
pub(crate) fn read_regular_driver(driver_path: &Path) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(driver_path)
        .map_err(|error| format!("cannot inspect driver {}: {error}", driver_path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "refusing symbolic link driver {}",
            driver_path.display()
        ));
    }
    if !meta.is_file() {
        return Err(format!(
            "driver {} is not a regular file",
            driver_path.display()
        ));
    }
    fs::read(driver_path)
        .map_err(|error| format!("cannot read driver {}: {error}", driver_path.display()))
}

/// Validate a caller-supplied receipt directory path without creating it:
/// must not exist as a symlink, non-directory, or non-empty directory.
pub(crate) fn validate_receipt_dir_available(receipt_dir: &Path) -> Result<(), String> {
    match fs::symlink_metadata(receipt_dir) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "cannot inspect receipt directory {}: {error}",
            receipt_dir.display()
        )),
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "refusing symbolic link receipt directory {}",
            receipt_dir.display()
        )),
        Ok(meta) if !meta.is_dir() => Err(format!(
            "receipt path {} exists and is not a directory",
            receipt_dir.display()
        )),
        Ok(_) => {
            let mut entries = fs::read_dir(receipt_dir).map_err(|error| {
                format!(
                    "cannot inspect receipt directory {}: {error}",
                    receipt_dir.display()
                )
            })?;
            if entries.next().is_some() {
                return Err(format!(
                    "receipt directory {} already exists and is not empty",
                    receipt_dir.display()
                ));
            }
            Ok(())
        }
    }
}

pub(crate) struct FrozenDriverGuard {
    dir: Option<PathBuf>,
    script: PathBuf,
}

impl FrozenDriverGuard {
    pub(crate) fn snapshot(
        receipt_dir: &Path,
        filename: &str,
        driver_bytes: &[u8],
    ) -> Result<Self, String> {
        let dir = receipt_dir.join(".driver");
        fs::create_dir(&dir)
            .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
        let script = dir.join(filename);
        if let Err(error) = fs::write(&script, driver_bytes) {
            let _ = fs::remove_dir_all(&dir);
            return Err(format!(
                "cannot snapshot driver {}: {error}",
                script.display()
            ));
        }
        Ok(Self {
            dir: Some(dir),
            script,
        })
    }

    pub(crate) fn script_path(&self) -> &Path {
        &self.script
    }

    pub(crate) fn remove_now(mut self) {
        if let Some(dir) = self.dir.take() {
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

impl Drop for FrozenDriverGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.dir.take() {
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

struct CaseExecution {
    exit_code: i32,
    seconds: f64,
    interrupted: Option<String>,
}

fn run_godot_case_supervised(
    godot_cmd: &GodotCommand,
    config: &FlashAttackRunConfig,
    env: &BTreeMap<String, String>,
    run_log: &Path,
) -> Result<CaseExecution, FlashAttackError> {
    if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
        reap_descendants();
        return Ok(CaseExecution {
            exit_code: interrupted_exit_code(),
            seconds: 0.0,
            interrupted: Some(reason),
        });
    }

    let run_stdout = File::create_new(run_log).map_err(|error| {
        FlashAttackError::Runtime(format!("cannot create {}: {error}", run_log.display()))
    })?;
    let run_stderr = run_stdout.try_clone().map_err(|error| {
        FlashAttackError::Runtime(format!("cannot duplicate {}: {error}", run_log.display()))
    })?;

    let mut cmd = build_supervised_command(
        godot_cmd,
        config.pdeathsig_self_exe.as_deref(),
        &config.repo_root,
        env,
        run_stdout,
        run_stderr,
    );
    let started = Instant::now();
    let child = spawn_retrying_etxtbsy(&mut cmd).map_err(|error| {
        FlashAttackError::Runtime(format!(
            "cannot start {}: {error}",
            Path::new(godot_cmd.program()).display()
        ))
    })?;
    let mut guard = ProcessGroupGuard::new(child, config.cancel_grace);
    let mut interrupted: Option<String> = None;

    let exit_code = loop {
        if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
            let status = terminate_process_group(guard.child_mut(), config.cancel_grace).ok();
            guard.disarm();
            interrupted = Some(reason);
            break status
                .as_ref()
                .map_or_else(interrupted_exit_code, status_exit_code);
        }

        match guard.child_mut().try_wait() {
            Ok(Some(status)) => {
                guard.disarm();
                break status_exit_code(&status);
            }
            Ok(None) => {}
            Err(error) => {
                let _ = terminate_process_group(guard.child_mut(), config.cancel_grace);
                guard.disarm();
                reap_descendants();
                return Err(FlashAttackError::Runtime(format!(
                    "failed polling flash-attack process: {error}"
                )));
            }
        }

        let remaining = config.case_timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            let _ = terminate_process_group(guard.child_mut(), config.timeout_grace);
            guard.disarm();
            break TIMEOUT_EXIT_CODE;
        }
        std::thread::sleep(remaining.min(POLL_STEP));
    };

    // Reap any detached `setsid` descendants adopted by our Linux subreaper
    // before inspecting logs, starting the next case, or releasing the run root.
    reap_descendants();

    Ok(CaseExecution {
        exit_code,
        seconds: round_tenths(started.elapsed()),
        interrupted,
    })
}

/// Execute `cases` inside one isolated run root, freezing the receipt census,
/// driver script, extension library, Godot project, and runtime pack for the
/// entire run, releasing the run root on every path, and atomically publishing
/// `<receipt_dir>/receipt.json`.
pub fn run_flash_attack_cases<F>(
    cases: &[FlashAttackCase],
    receipt_dir: &Path,
    provenance: GitProvenance,
    config: &FlashAttackRunConfig,
    mut on_case: F,
) -> Result<FlashAttackOutcome, FlashAttackError>
where
    F: FnMut(&CaseVerdict),
{
    if cases.is_empty() {
        return Err(FlashAttackError::Validation(
            "at least one flash-attack case is required".to_owned(),
        ));
    }
    super::cli::validate_cases(cases).map_err(FlashAttackError::Validation)?;
    if config.attacks == 0 {
        return Err(FlashAttackError::Validation(
            "attack count must be positive".into(),
        ));
    }
    if config.case_timeout.is_zero() {
        return Err(FlashAttackError::Validation(
            "case timeout must be positive".to_owned(),
        ));
    }
    if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
        return Err(FlashAttackError::Interrupted(reason));
    }

    // Freeze the receipt enemy-id set and driver bytes before creating any
    // workspace artifacts or launching Godot.
    let expected = load_receipt_enemy_ids(&config.repo_root.join(RECEIPTS_RELATIVE_PATH))
        .map_err(FlashAttackError::Validation)?;
    let driver_bytes = read_regular_driver(&config.repo_root.join(DRIVER_RELATIVE_PATH))
        .map_err(FlashAttackError::Validation)?;

    let abs_receipt = std::path::absolute(receipt_dir).map_err(|error| {
        FlashAttackError::Validation(format!(
            "cannot absolutize {}: {error}",
            receipt_dir.display()
        ))
    })?;
    validate_receipt_dir_available(&abs_receipt).map_err(FlashAttackError::Validation)?;

    if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
        return Err(FlashAttackError::Interrupted(reason));
    }

    fs::create_dir_all(&abs_receipt).map_err(|error| {
        FlashAttackError::Runtime(format!("cannot create {}: {error}", abs_receipt.display()))
    })?;

    let driver_guard =
        FrozenDriverGuard::snapshot(&abs_receipt, "native_flash_attack.gd", &driver_bytes)
            .map_err(FlashAttackError::Runtime)?;

    let run_root = create_run_root(
        &abs_receipt.join("run-root"),
        &RunRootOptions::new(&config.repo_root).with_profile(BuildProfile::Debug),
    )
    .map_err(|error| FlashAttackError::Validation(error.to_string()))?;
    let run_root_guard = RunRootGuard::new(&run_root);
    let run_root_pack = run_root.pack();

    let mut results = Vec::with_capacity(cases.len());
    let mut interrupted: Option<String> = None;

    for case in cases {
        if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
            interrupted = Some(reason);
            break;
        }

        let report_path = abs_receipt.join(format!("{}-report.json", case.name));
        let godot_log = abs_receipt.join(format!("{}-godot.log", case.name));
        let run_log = abs_receipt.join(format!("{}-run.log", case.name));
        let saves = abs_receipt.join(format!("{}-saves", case.name));
        // A preceding driver invocation could have written a later case's
        // paths. Never consume those files or truncate them for a new run.
        if let Some(failure) = [&report_path, &godot_log, &run_log, &saves]
            .into_iter()
            .find_map(|path| match fs::symlink_metadata(path) {
                Err(error) if error.kind() == ErrorKind::NotFound => None,
                Err(error) => Some(format!("cannot inspect {}: {error}", path.display())),
                Ok(_) => Some(format!("case output already exists: {}", path.display())),
            })
        {
            let refused = CaseVerdict {
                case: case.name.clone(),
                formation: case.formation_hex(),
                godot_exit: None,
                seconds: 0.0,
                flash_attacks: 0,
                pass: false,
                failures: vec![failure],
            };
            on_case(&refused);
            results.push(refused);
            continue;
        }
        fs::create_dir(&saves).map_err(|error| {
            FlashAttackError::Runtime(format!("cannot create {}: {error}", saves.display()))
        })?;

        let env = build_case_env(
            &config.inherited_env,
            case.formation,
            &saves,
            &report_path,
            &run_root_pack,
            config.attacks,
        )
        .map_err(FlashAttackError::Validation)?;
        let godot_cmd = build_flash_godot_command(
            &run_root,
            config.godot.clone(),
            &godot_log,
            driver_guard.script_path(),
        )?;

        let exec = run_godot_case_supervised(&godot_cmd, config, &env, &run_log)?;
        let case_interrupted = exec
            .interrupted
            .or_else(|| interruption_reason(config.cancel.as_deref()));

        let (report, mut failures) = if let Some(reason) = &case_interrupted {
            // Tolerate missing or truncated reports when interrupted mid-case.
            let partial = read_json_report(&report_path, Some(&run_log))
                .ok()
                .flatten();
            (partial, vec![reason.clone()])
        } else {
            match read_json_report(&report_path, Some(&run_log)) {
                Ok(Some(value)) => {
                    let list = verdict(&value, &expected, config.attacks);
                    (Some(value), list)
                }
                Ok(None) => (
                    None,
                    vec![format!("no report (godot exit {})", exec.exit_code)],
                ),
                Err(error) => (None, vec![error.to_string()]),
            }
        };

        if case_interrupted.is_none() && exec.exit_code != 0 {
            failures.push(format!("godot exited {}", exec.exit_code));
        }

        let (backend, cancel) = if case_interrupted.is_some() {
            (&ExitLeakBackend::InProcess, None)
        } else {
            (&config.exit_leaks, config.cancel.as_deref())
        };
        match scan_exit_leaks_cancellable(backend, &run_log, &godot_log, cancel) {
            Ok(lines) => failures.extend(lines),
            Err(error) => failures.push(error.to_string()),
        }
        let case_interrupted =
            case_interrupted.or_else(|| interruption_reason(config.cancel.as_deref()));

        let flashes = flash_attack_count(report.as_ref());
        let case_verdict = CaseVerdict {
            case: case.name.clone(),
            formation: case.formation_hex(),
            godot_exit: Some(exec.exit_code),
            seconds: exec.seconds,
            flash_attacks: flashes,
            pass: case_interrupted.is_none() && failures.is_empty(),
            failures,
        };
        on_case(&case_verdict);
        results.push(case_verdict);

        if let Some(reason) = case_interrupted {
            interrupted = Some(reason);
            break;
        }
    }

    reap_descendants();
    driver_guard.remove_now();

    if interrupted.is_none() {
        interrupted = interruption_reason(config.cancel.as_deref());
    }

    if interrupted.is_some() {
        let _ = run_root_guard.release_now();
    } else {
        run_root_guard.release_now().map_err(|error| {
            FlashAttackError::Runtime(format!("cannot release run root: {error}"))
        })?;
    }

    let mut receipt = FlashAttackReceipt {
        git: provenance,
        attacks: config.attacks,
        interrupted,
        run_root: run_root.record.clone(),
        cases: results,
    };
    let receipt_path = publish_cancellable(
        &mut receipt,
        || interruption_reason(config.cancel.as_deref()),
        FlashAttackReceipt::interrupt,
        |report| write_receipt(&abs_receipt, report),
    )
    .map_err(FlashAttackError::Runtime)?;
    let interrupted = receipt.interrupted.clone();
    Ok(FlashAttackOutcome {
        receipt,
        receipt_path,
        interrupted,
    })
}
