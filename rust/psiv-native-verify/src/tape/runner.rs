//! Native tape replay execution, process-group supervision, provenance
//! collection, and RSS verdict evaluation (`#887`).
//!
//! Reuses [`crate::run_root`], [`crate::godot`], [`crate::native_rss`],
//! [`crate::certification`], and [`super::evidence`] without duplicating
//! run-root, Godot command, exit-leak, or observation contracts.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;

use crate::certification::orchestrate::{RunRootGuard, format_stop_signal, stopped_signal};
use crate::certification::runner::{ExitLeakBackend, scan_exit_leaks_cancellable};
use crate::godot::GodotExecutable;
use crate::native_rss;
use crate::run_root::{BuildProfile, RunRoot, RunRootOptions, create_run_root};

use super::cli::TapeArgs;
use super::env::{ReplayEnvInputs, build_replay_env, build_tape_godot_command};
use super::evidence::{
    CodePaths, MappedExtension, ObservationRequest, ReplayCheckpoints, ReplayInput, TapeReceipt,
    host_power_at, load_observation_requests, mapped_extension_in_process_tree_at,
    observations_passed, optional_sha256_file, pack_manifest_sha256, read_json_report,
    report_errors, round_elapsed_s, sha256_file, source_identity, write_receipt,
};
use super::process::run_godot_supervised;

/// Default grace period after `SIGTERM` before `SIGKILL` on replay timeout.
pub const DEFAULT_TIMEOUT_GRACE: Duration = Duration::from_secs(2);

/// Default grace period after `SIGTERM` before `SIGKILL` on cancellation/interrupt.
pub const DEFAULT_CANCEL_GRACE: Duration = Duration::from_millis(500);

/// Typed failure surfaced by [`replay_tape`] and [`replay_tape_with_probe`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TapeError {
    /// Invalid CLI arguments, missing inputs, or preflight refusal (exit 2).
    Validation(String),
    /// Runtime error during run-root setup, observations, replay, or receipt I/O (exit 1).
    Runtime(String),
    /// Cooperative cancellation stopped the replay and tore down its process group.
    Interrupted(String),
}

impl fmt::Display for TapeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(msg) | Self::Runtime(msg) | Self::Interrupted(msg) => {
                formatter.write_str(msg)
            }
        }
    }
}

impl Error for TapeError {}

/// Execution configuration for [`replay_tape`] and [`replay_tape_with_probe`].
#[derive(Debug, Clone)]
pub struct TapeRunConfig {
    /// Repository root containing `tools/native/native_tape.gd` and `.godot-version`.
    pub repo_root: PathBuf,
    /// Verifier executable path hashed under `code_identity["verifier"]`.
    pub verifier_path: PathBuf,
    /// Resolved, version-checked Godot executable.
    pub godot: GodotExecutable,
    /// Optional explicit `xvfb-run` executable path (defaults to `"xvfb-run"` on `PATH`).
    pub xvfb_run_bin: Option<PathBuf>,
    /// Exit-leak scanner backend (`InProcess` `psiv_exit_leaks` by default).
    pub exit_leaks: ExitLeakBackend,
    /// Caller environment snapshot stripped of all inherited `PSIV_*` keys.
    pub inherited_env: BTreeMap<String, String>,
    /// Root of sysfs for `host_power` observation (defaults to `/sys`).
    pub sys_root: PathBuf,
    /// Root of procfs for `/proc/<pid>/maps` and `loadavg` (defaults to `/proc`).
    pub proc_root: PathBuf,
    /// When set on Linux, launches the replay child via `<exe> __exec-pdeathsig <ppid> --`
    /// so kernel `SIGTERM` is delivered if the parent verifier exits abruptly.
    pub pdeathsig_self_exe: Option<PathBuf>,
    /// Grace period between `SIGTERM` and `SIGKILL` on timeout (default: 2 s).
    pub timeout_grace: Duration,
    /// Grace period between `SIGTERM` and `SIGKILL` on cancellation (default: 0.5 s).
    pub cancel_grace: Duration,
    /// Optional cooperative cancellation flag polled during replay.
    pub cancel: Option<Arc<AtomicBool>>,
}

impl TapeRunConfig {
    /// Build a default configuration targeting the host `/sys` and `/proc` with
    /// in-process exit-leak scanning. The caller supplies one validated environment
    /// snapshot with [`Self::with_inherited_env`].
    #[must_use]
    pub fn new(
        repo_root: impl Into<PathBuf>,
        verifier_path: impl Into<PathBuf>,
        godot: GodotExecutable,
    ) -> Self {
        Self {
            repo_root: repo_root.into(),
            verifier_path: verifier_path.into(),
            godot,
            xvfb_run_bin: None,
            exit_leaks: ExitLeakBackend::InProcess,
            inherited_env: BTreeMap::new(),
            sys_root: PathBuf::from("/sys"),
            proc_root: PathBuf::from("/proc"),
            pdeathsig_self_exe: None,
            timeout_grace: DEFAULT_TIMEOUT_GRACE,
            cancel_grace: DEFAULT_CANCEL_GRACE,
            cancel: None,
        }
    }

    #[must_use]
    pub fn with_xvfb_run_bin(mut self, path: impl Into<PathBuf>) -> Self {
        self.xvfb_run_bin = Some(path.into());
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
    pub fn with_host_roots(
        mut self,
        sys_root: impl Into<PathBuf>,
        proc_root: impl Into<PathBuf>,
    ) -> Self {
        self.sys_root = sys_root.into();
        self.proc_root = proc_root.into();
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

pub(crate) fn interruption_reason(cancel: Option<&AtomicBool>) -> Option<String> {
    if let Some(sig) = stopped_signal() {
        return Some(format_stop_signal(sig));
    }
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Some("interrupted".to_owned());
    }
    None
}

pub(crate) fn interrupted_exit_code() -> i32 {
    stopped_signal().map_or(-1, |sig| -i32::from(sig))
}

/// Completed replay outcome with its persisted receipt and wall-clock duration.
#[derive(Debug, Clone, PartialEq)]
pub struct TapeOutcome {
    pub receipt: TapeReceipt,
    pub receipt_path: PathBuf,
    pub elapsed_s: f64,
}

/// Execute one isolated native tape replay using real `/proc` extension-map
/// observation under `config.proc_root`.
pub fn replay_tape(args: &TapeArgs, config: &TapeRunConfig) -> Result<TapeOutcome, TapeError> {
    let proc_root = config.proc_root.clone();
    replay_tape_with_probe(args, config, move |pid, library| {
        mapped_extension_in_process_tree_at(&proc_root, pid, library)
    })
}

/// Execute one isolated native tape replay with a caller-supplied
/// extension-mapping probe hook (for deterministic negative-control testing).
pub fn replay_tape_with_probe<F>(
    args: &TapeArgs,
    config: &TapeRunConfig,
    mut probe_mapped: F,
) -> Result<TapeOutcome, TapeError>
where
    F: FnMut(u32, &Path) -> Option<MappedExtension>,
{
    args.validate_options().map_err(TapeError::Validation)?;

    let tape = resolve_regular_input(&args.tape, "--tape")?;
    let source = args
        .from_save
        .as_deref()
        .map(|p| resolve_regular_input(p, "--from-save"))
        .transpose()?;
    let expected = args
        .expect_save
        .as_deref()
        .map(|p| resolve_regular_input(p, "--expect-save"))
        .transpose()?;
    let written = args
        .expect_written_save
        .as_deref()
        .map(|p| resolve_regular_input(p, "--expect-written-save"))
        .transpose()?;
    let probe_save = args
        .rss_probe_save
        .as_deref()
        .map(|p| resolve_regular_input(p, "--rss-probe-save"))
        .transpose()?;
    let checkpoints = args
        .checkpoints
        .as_deref()
        .map(|p| resolve_regular_input(p, "--checkpoints"))
        .transpose()?;

    let pack_input = args
        .pack
        .clone()
        .unwrap_or_else(|| config.repo_root.join("runtime-pack"));
    let pack = fs::canonicalize(&pack_input).map_err(|error| {
        TapeError::Validation(format!(
            "cannot resolve --pack {}: {error}",
            pack_input.display()
        ))
    })?;
    let expected_manifest =
        pack_manifest_sha256(&pack).map_err(|error| TapeError::Validation(error.to_string()))?;

    if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
        return Err(TapeError::Interrupted(reason));
    }

    let out = std::path::absolute(&args.out).map_err(|error| {
        TapeError::Validation(format!(
            "cannot resolve --out {}: {error}",
            args.out.display()
        ))
    })?;
    create_fresh_output_dir(&out)?;

    let mut rr_opts = RunRootOptions::new(&config.repo_root)
        .with_profile(BuildProfile::Debug)
        .with_pack(&pack);
    if let Some(lib) = &args.library {
        rr_opts = rr_opts.with_library(lib);
    }
    let run_root = create_run_root(&out.join("run-root"), &rr_opts)
        .map_err(|error| TapeError::Runtime(error.to_string()))?;
    let guard = RunRootGuard::new(&run_root);
    if run_root.record.pack_sha256.as_ref() != Some(&expected_manifest) {
        return Err(TapeError::Runtime(
            "launch pack differs from the selected input".into(),
        ));
    }

    replay_from(
        args,
        config,
        &run_root,
        guard,
        &tape,
        source.as_deref(),
        expected.as_deref(),
        written.as_deref(),
        &pack,
        probe_save.as_deref(),
        checkpoints.as_deref(),
        &out,
        &mut probe_mapped,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "matches verify_native_tape.py::replay_from resolved path parameters cleanly"
)]
fn replay_from<F>(
    args: &TapeArgs,
    config: &TapeRunConfig,
    run_root: &RunRoot,
    guard: RunRootGuard<'_>,
    tape: &Path,
    source: Option<&Path>,
    expected: Option<&Path>,
    written: Option<&Path>,
    pack: &Path,
    probe_save: Option<&Path>,
    checkpoints: Option<&Path>,
    out: &Path,
    probe_mapped: &mut F,
) -> Result<TapeOutcome, TapeError>
where
    F: FnMut(u32, &Path) -> Option<MappedExtension>,
{
    let saves = out.join("saves");
    fs::create_dir(&saves).map_err(|error| {
        TapeError::Runtime(format!("cannot create {}: {error}", saves.display()))
    })?;
    let native_report = out.join("native.json");
    let snapshot = out.join("slot_1.snapshot.sram");
    let run_log = out.join("godot-run.log");
    let godot_log = out.join("godot.log");
    let capture = out.join("selected-1280x800.png");

    let input = ReplayInput::read(tape, source).map_err(TapeError::Validation)?;
    let observations: Vec<ObservationRequest> =
        load_observation_requests(args.observations.as_deref(), Some(&input.tape_sha256))
            .map_err(|error| TapeError::Runtime(format!("invalid observations: {error}")))?;
    let observations_file = out.join("observations.json");
    if !observations.is_empty() {
        let mut text = serde_json::to_string_pretty(&observations).map_err(|error| {
            TapeError::Runtime(format!("cannot encode observations.json: {error}"))
        })?;
        text.push('\n');
        fs::write(&observations_file, text).map_err(|error| {
            TapeError::Runtime(format!(
                "cannot write {}: {error}",
                observations_file.display()
            ))
        })?;
    }
    let observation_dir = out.join("observations");
    fs::create_dir(&observation_dir).map_err(|error| {
        TapeError::Runtime(format!(
            "cannot create {}: {error}",
            observation_dir.display()
        ))
    })?;

    let rendered =
        args.render_capture || observations.iter().any(|item| item.capture == Some(true));
    let probe_sha = probe_save
        .map(sha256_file)
        .transpose()
        .map_err(|e| TapeError::Runtime(e.to_string()))?;
    if let Some(probe_path) = probe_save {
        // Copy only: the source probe save is never opened for writing.
        let bytes = fs::read(probe_path).map_err(|error| {
            TapeError::Runtime(format!("cannot read {}: {error}", probe_path.display()))
        })?;
        let dest = saves.join(format!("slot_{}.sram", native_rss::PROBE_SLOT + 1));
        fs::write(&dest, bytes).map_err(|error| {
            TapeError::Runtime(format!("cannot write {}: {error}", dest.display()))
        })?;
    }
    let expected_sha = expected
        .map(sha256_file)
        .transpose()
        .map_err(|e| TapeError::Runtime(e.to_string()))?;
    let written_sha = written
        .map(sha256_file)
        .transpose()
        .map_err(|e| TapeError::Runtime(e.to_string()))?;

    let plan = ReplayCheckpoints::prepare(checkpoints, out)
        .map_err(|error| TapeError::Runtime(error.to_string()))?;
    let run_root_pack = run_root.pack();
    let (env, removed_psiv_keys) = build_replay_env(
        &config.inherited_env,
        &ReplayEnvInputs {
            runtime_pack: &run_root_pack,
            saves: &saves,
            tape,
            source_save: source,
            expect_save: expected,
            expect_written_save: written,
            expect_map: args.expect_map,
            expect_cell: args.expect_cell.as_deref(),
            native_report: &native_report,
            snapshot: &snapshot,
            capture: args.render_capture.then_some(capture.as_path()),
            checkpoints: plan.frozen.as_deref(),
            observations_file: (!observations.is_empty()).then_some(observations_file.as_path()),
            observation_dir: &observation_dir,
            stop_at: args.stop_at,
            rss_every: args.rss_every,
            probe_save: probe_save.zip(probe_sha.as_deref()),
            drop_pad_at: args.drop_pad_at,
        },
    )?;

    let godot_cmd = build_tape_godot_command(
        run_root,
        config,
        rendered,
        &godot_log,
        &config.repo_root.join("tools/native/native_tape.gd"),
    )?;
    let command_argv = godot_cmd
        .argv_utf8()
        .map_err(|error| TapeError::Runtime(error.to_string()))?;

    let code_paths = CodePaths {
        extension: run_root.library.clone(),
        driver: config.repo_root.join("tools/native/native_tape.gd"),
        verifier: config.verifier_path.clone(),
        godot: godot_cmd.godot().path().to_path_buf(),
    };
    let code_before = code_paths
        .collect_map()
        .map_err(|error| TapeError::Runtime(error.to_string()))?;
    if code_before
        .get("extension")
        .is_none_or(|file| file.sha256 != run_root.record.library_sha256)
    {
        return Err(TapeError::Runtime(
            "launch library changed before replay".into(),
        ));
    }
    let git_before = source_identity(&config.repo_root)
        .map_err(|error| TapeError::Runtime(error.to_string()))?;
    let pack_manifest_before =
        pack_manifest_sha256(pack).map_err(|error| TapeError::Runtime(error.to_string()))?;
    if run_root.record.pack_sha256.as_ref() != Some(&pack_manifest_before)
        || pack_manifest_sha256(&run_root_pack)
            .map_err(|error| TapeError::Runtime(error.to_string()))?
            != pack_manifest_before
    {
        return Err(TapeError::Runtime(
            "launch pack changed before replay".into(),
        ));
    }
    let canonical_library = fs::canonicalize(&run_root.library).map_err(|error| {
        TapeError::Runtime(format!(
            "cannot canonicalize {}: {error}",
            run_root.library.display()
        ))
    })?;

    let run = run_godot_supervised(
        &godot_cmd,
        config,
        &env,
        &run_log,
        Duration::from_secs(args.timeout as u64),
        &canonical_library,
        probe_mapped,
    )?;

    let mut after = Postflight {
        cancel: config.cancel.as_deref(),
        interrupted: run.interrupted,
        errors: Vec::new(),
    };

    // With the bracket, slot 1 holds the probe save again after the run; the
    // driver kept the run's own slot file beside it.
    let live_slot = saves.join(if probe_save.is_some() {
        native_rss::RUN_SLOT_FILE
    } else {
        "slot_1.sram"
    });

    // Keep completed local outputs even if a signal halts the more expensive
    // postflight work. Unknown hashes stay absent in a partial receipt.
    let live_slot_sha256 = after.record(optional_sha256_file(&live_slot)).flatten();
    let snapshot_sha256 = after.record(optional_sha256_file(&snapshot)).flatten();
    let capture_recorded = after.record(optional_regular_path(&capture)).flatten();
    let result = after
        .record(read_json_report(&native_report, Some(&run_log)))
        .flatten();
    let source_after = source.and_then(|path| after.measure(|| sha256_file(path)));
    let probe_sha_after = probe_save.and_then(|path| after.measure(|| sha256_file(path)));
    let checkpoint_saves_stable = !after.stopped() && plan.stable();
    let checkpoints_ok = plan.passed(result.as_ref());
    let code_after = after
        .measure(|| code_paths.collect_map())
        .unwrap_or_default();
    let git_after = after.measure(|| source_identity(&config.repo_root));
    let pack_manifest_after = after.measure(|| pack_manifest_sha256(pack));
    let launch_pack_unverified = after
        .measure(|| pack_manifest_sha256(&run_root_pack))
        .as_ref()
        != Some(&pack_manifest_before);
    if launch_pack_unverified && !after.stopped() {
        after
            .errors
            .push("launch pack manifest changed or is unreadable".into());
    }
    let tape_sha_after = after.measure(|| sha256_file(tape));

    // Reap the workers and hash the private extension before releasing it.
    after.record(guard.release_now());
    let exit_leaks = if after.stopped() {
        after.record(scan_exit_leaks_cancellable(
            &ExitLeakBackend::InProcess,
            &run_log,
            &godot_log,
            None,
        ))
    } else {
        after.record(scan_exit_leaks_cancellable(
            &config.exit_leaks,
            &run_log,
            &godot_log,
            config.cancel.as_deref(),
        ))
    }
    .unwrap_or_default();
    if !after.stopped() {
        after.errors.extend(report_errors(
            &input,
            args,
            result.as_ref(),
            &snapshot,
            &capture,
        ));
    }
    let obs_ok =
        !after.stopped() && observations_passed(&observations, result.as_ref(), &observation_dir);
    let power = host_power_at(&config.sys_root, &config.proc_root);

    let mut rss = args.rss_bound_mb.map(|bound_mb| {
        let warmup = args.rss_warmup_frames.expect("validated rss_warmup_frames");
        let object_bound = args
            .rss_object_bound
            .unwrap_or(native_rss::DEFAULT_OBJECT_BOUND);
        let samples = result
            .as_ref()
            .and_then(Value::as_object)
            .and_then(|obj| obj.get("rss_samples"))
            .unwrap_or(&Value::Null);
        let probes = result
            .as_ref()
            .and_then(Value::as_object)
            .and_then(|obj| obj.get("rss_probes"))
            .unwrap_or(&Value::Null);
        native_rss::rss_verdict(
            samples,
            warmup,
            bound_mb,
            object_bound,
            native_rss::FLOOR_FRAMES,
            native_rss::GAP_LIMIT_FRAMES,
            probes,
        )
    });

    if !super::evidence::sampling_complete(args, result.as_ref()) {
        let problem = "RSS samples do not cover the replay at the requested cadence";
        after.errors.push(problem.to_owned());
        if let Some(verdict) = &mut rss {
            verdict["pass"] = Value::Bool(false);
            verdict["coverage_error"] = Value::String(problem.to_owned());
        }
    }

    let effective_psiv_env: BTreeMap<String, String> = env
        .iter()
        .filter(|(k, _)| k.starts_with("PSIV_"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    let elapsed_rounded =
        round_elapsed_s(run.elapsed_s).map_err(|e| TapeError::Runtime(e.to_string()))?;

    let mut receipt = TapeReceipt {
        command: command_argv,
        exit_code: run.exit_code,
        elapsed_s: elapsed_rounded,
        started_at_utc: run.started_at_utc,
        ended_at_utc: run.ended_at_utc,
        code_identity_before: code_before,
        code_identity_after: code_after,
        source_identity_before: git_before,
        source_identity_after: git_after,
        identity_stable: false,
        mapped_extension: run.mapped,
        mapped_library_matches_preflight: false,
        pack_manifest_sha256_before: pack_manifest_before,
        tape_sha256_before: input.tape_sha256,
        effective_psiv_env,
        removed_inherited_psiv_keys: removed_psiv_keys,
        run_root: run_root.record.clone(),
        tape: path_utf8(tape)?,
        tape_sha256: tape_sha_after,
        source_save: source.map(path_utf8).transpose()?,
        source_sha256_before: input.source_sha256,
        source_sha256_after: source_after,
        live_slot_sha256,
        expected_save: expected.map(path_utf8).transpose()?,
        expected_sha256: expected_sha,
        expected_written_save: written.map(path_utf8).transpose()?,
        expected_written_sha256: written_sha,
        ordinary_save_matches: false,
        ordinary_save_acknowledged: false,
        snapshot_sha256,
        pack: path_utf8(pack)?,
        pack_manifest_sha256: pack_manifest_after,
        launch_pack_unverified,
        native_report: result,
        godot_log: path_utf8(&godot_log)?,
        run_log: path_utf8(&run_log)?,
        capture: capture_recorded,
        exit_leaks,
        checkpoints_file: checkpoints.map(path_utf8).transpose()?,
        checkpoint_saves_sha256: plan.hashes,
        checkpoint_saves_stable,
        checkpoints_passed: checkpoints_ok,
        observations,
        observations_passed: obs_ok,
        host_power: power,
        rss_probe_save: probe_save.map(path_utf8).transpose()?,
        rss_probe_save_sha256_before: probe_sha,
        rss_probe_save_sha256_after: probe_sha_after,
        rss,
        interrupted: after.interrupted,
        evidence_errors: after.errors,
        pass: false,
    }
    .finalize();

    let receipt_path = publish(out, &mut receipt, || {
        interruption_reason(config.cancel.as_deref())
    })?;

    if let Some(reason) = receipt.interrupted.as_ref() {
        return Err(TapeError::Interrupted(format!(
            "{reason}; {:.2}s; receipt={}",
            run.elapsed_s,
            receipt_path.display()
        )));
    }

    Ok(TapeOutcome {
        receipt,
        receipt_path,
        elapsed_s: run.elapsed_s,
    })
}

/// Keep measured values and diagnostics together. Signals can arrive while a
/// Git subprocess, decoder or file digest is in progress.
struct Postflight<'a> {
    cancel: Option<&'a AtomicBool>,
    interrupted: Option<String>,
    errors: Vec<String>,
}

impl Postflight<'_> {
    fn stopped(&mut self) -> bool {
        if self.interrupted.is_none() {
            self.interrupted = interruption_reason(self.cancel);
        }
        self.interrupted.is_some()
    }

    fn record<T>(&mut self, value: Result<T, impl fmt::Display>) -> Option<T> {
        match value {
            Ok(value) => Some(value),
            Err(error) => {
                self.errors.push(error.to_string());
                None
            }
        }
    }

    fn measure<T, E: fmt::Display>(&mut self, read: impl FnOnce() -> Result<T, E>) -> Option<T> {
        if self.stopped() {
            return None;
        }
        self.record(read())
    }
}

/// A stop during report assembly, serialization or the final flush must
/// produce the same failing receipt as a stop during replay.
fn publish(
    out: &Path,
    receipt: &mut TapeReceipt,
    stopped: impl Fn() -> Option<String>,
) -> Result<PathBuf, TapeError> {
    if let Some(reason) = stopped() {
        receipt.interrupt(reason);
    }
    let path = write_receipt(out, receipt).map_err(|e| TapeError::Runtime(e.to_string()))?;
    if receipt.interrupted.is_none()
        && let Some(reason) = stopped()
    {
        receipt.interrupt(reason);
        write_receipt(out, receipt).map_err(|e| TapeError::Runtime(e.to_string()))?;
    }
    Ok(path)
}

pub(crate) fn resolve_regular_input(path: &Path, label: &str) -> Result<PathBuf, TapeError> {
    let canonical = fs::canonicalize(path).map_err(|error| {
        TapeError::Validation(format!(
            "cannot resolve {label} {}: {error}",
            path.display()
        ))
    })?;
    let meta = fs::metadata(&canonical).map_err(|error| {
        TapeError::Validation(format!(
            "cannot inspect {label} {}: {error}",
            canonical.display()
        ))
    })?;
    if !meta.is_file() {
        return Err(TapeError::Validation(format!(
            "{label} {} is not a regular file",
            canonical.display()
        )));
    }
    Ok(canonical)
}

fn create_fresh_output_dir(out: &Path) -> Result<(), TapeError> {
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|error| {
            TapeError::Runtime(format!("cannot create {}: {error}", parent.display()))
        })?;
    }
    fs::create_dir(out).map_err(|error| {
        if error.kind() == ErrorKind::AlreadyExists {
            TapeError::Validation(format!(
                "output directory already exists: {}",
                out.display()
            ))
        } else {
            TapeError::Runtime(format!("cannot create {}: {error}", out.display()))
        }
    })
}

fn optional_regular_path(path: &Path) -> Result<Option<String>, TapeError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(TapeError::Runtime(format!(
                    "refusing symbolic link capture {}",
                    path.display()
                )));
            }
            if !meta.is_file() {
                return Err(TapeError::Runtime(format!(
                    "refusing non-regular capture {}",
                    path.display()
                )));
            }
            path_utf8(path).map(Some)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(TapeError::Runtime(format!(
            "cannot inspect {}: {error}",
            path.display()
        ))),
    }
}

pub(crate) fn path_utf8(path: &Path) -> Result<String, TapeError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| TapeError::Runtime(format!("path is not valid UTF-8: {}", path.display())))
}

pub(crate) fn opt_path_utf8(path: Option<&Path>) -> Result<String, TapeError> {
    match path {
        Some(p) => path_utf8(p),
        None => Ok(String::new()),
    }
}
