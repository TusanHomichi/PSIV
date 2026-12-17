//! Headless Bevy (`live_planes`, software Vulkan) execution and receipt
//! verification for `psiv-native-verify flash-attack --backend bevy` (`#887`).
//!
//! Invokes a prebuilt `psiv-bevy-preview flash-attack` binary for each case
//! under an isolated empty scratch directory and `saves/` check, re-verifies
//! runtime-pack and host integrity around each launch, validates `report.json`
//! via [`bevy_verdict`], and checks every PNG capture's dimensions and decoded
//! RGB24 SHA-256 via [`crate::certification::bevy::checked_shot`].

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use psiv_data::capture::BevyAdapterReceipt;
use serde_json::{Value, json};

use crate::certification::admission::require_executable_path;
use crate::certification::bevy::{
    self, BEVY_STRIPPED_INHERITED_ENV_KEYS, CaptureBackendKind, ReceiptClaim,
};
use crate::certification::orchestrate::reap_descendants;
use crate::certification::provenance::{GitProvenance, publish_cancellable, quarantine_report};
use crate::certification::runner::round_tenths;
use crate::driver::{
    DEFAULT_CANCEL_GRACE, DEFAULT_TIMEOUT_GRACE, DriverRun, interruption_reason,
    validate_receipt_dir_available,
};
use crate::scan::Scan;
use crate::tape::evidence::PackFingerprint;

use super::runner::{FlashAttackError, FlashAttackOutcome};
use super::verdict::{
    CaseVerdict, FlashAttackCase, FlashAttackReceipt, bevy_verdict, flash_attack_count,
    load_receipt_enemy_ids, write_receipt,
};
use super::{DEFAULT_ATTACKS, DEFAULT_CASE_TIMEOUT_SECS, RECEIPTS_RELATIVE_PATH};

/// Execution configuration for [`run_bevy_flash_attack_cases`].
#[derive(Debug, Clone)]
pub struct BevyFlashConfig {
    /// Repository root containing `oracle/fixtures/battle_animation_remainder.json`.
    pub repo_root: PathBuf,
    /// Prebuilt `psiv-bevy-preview` executable.
    pub bevy_host: PathBuf,
    /// Pinned runtime pack passed to `--pack` for every case.
    pub runtime_pack: PathBuf,
    /// Required flash attacks per case (default: [`DEFAULT_ATTACKS`]).
    pub attacks: usize,
    /// Wall-clock timeout budget per case (default: 300 s).
    pub case_timeout: Duration,
    /// Caller environment snapshot filtered per case (never passes `PSIV_*`, `WGPU_*`, or `DISPLAY`).
    pub inherited_env: BTreeMap<String, String>,
    /// When set on Linux, launches the host via `<exe> __exec-pdeathsig <ppid> --`.
    pub pdeathsig_self_exe: Option<PathBuf>,
    /// Grace period between `SIGTERM` and `SIGKILL` on case timeout.
    pub timeout_grace: Duration,
    /// Grace period between `SIGTERM` and `SIGKILL` on cancellation.
    pub cancel_grace: Duration,
    /// Optional cooperative cancellation flag polled during execution.
    pub cancel: Option<Arc<AtomicBool>>,
}

impl BevyFlashConfig {
    /// Construct a default configuration targeting a prebuilt Bevy host and runtime pack.
    #[must_use]
    pub fn new(
        repo_root: impl Into<PathBuf>,
        bevy_host: impl Into<PathBuf>,
        runtime_pack: impl Into<PathBuf>,
    ) -> Self {
        Self {
            repo_root: repo_root.into(),
            bevy_host: bevy_host.into(),
            runtime_pack: runtime_pack.into(),
            attacks: DEFAULT_ATTACKS,
            case_timeout: Duration::from_secs(DEFAULT_CASE_TIMEOUT_SECS),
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

struct ClaimGuard {
    claim: ReceiptClaim,
    published: bool,
}

impl ClaimGuard {
    fn new(claim: ReceiptClaim) -> Self {
        Self {
            claim,
            published: false,
        }
    }

    fn path(&self) -> &Path {
        self.claim.path()
    }

    fn check(&self) -> Result<(), FlashAttackError> {
        self.claim.check().map_err(FlashAttackError::Runtime)
    }

    fn quarantine_unexpected_receipt(&self) -> Result<(), FlashAttackError> {
        if quarantine_report(self.path(), "receipt.json").map_err(FlashAttackError::Runtime)? {
            return Err(FlashAttackError::Runtime(format!(
                "untrusted receipt.json appeared in {}",
                self.path().display()
            )));
        }
        Ok(())
    }

    fn mark_published(&mut self) {
        self.published = true;
    }
}

impl Drop for ClaimGuard {
    fn drop(&mut self) {
        if !self.published && self.claim.check_root().is_ok() {
            let _ = quarantine_report(self.claim.path(), "receipt.json");
        }
    }
}

fn scanned_validation<T, E: std::fmt::Display>(
    scan: Scan<'_>,
    result: Result<T, E>,
) -> Result<T, FlashAttackError> {
    scan.check().map_err(FlashAttackError::Interrupted)?;
    result.map_err(|error| FlashAttackError::Validation(error.to_string()))
}

fn scanned_runtime<T, E: std::fmt::Display>(
    scan: Scan<'_>,
    result: Result<T, E>,
) -> Result<T, FlashAttackError> {
    scan.check().map_err(FlashAttackError::Interrupted)?;
    result.map_err(|error| FlashAttackError::Runtime(error.to_string()))
}

fn canonical_pack_dir(pack: &Path) -> Result<PathBuf, String> {
    let canonical = fs::canonicalize(pack)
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
    let _ = canonical.to_str().ok_or_else(|| {
        format!(
            "runtime pack path is not valid UTF-8: {}",
            canonical.display()
        )
    })?;
    Ok(canonical)
}

fn build_bevy_flash_env(inherited: &BTreeMap<String, String>) -> BTreeMap<String, String> {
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
    env
}

struct PinnedInputs {
    host: PathBuf,
    host_sha256: String,
    pack: PackFingerprint,
}

impl PinnedInputs {
    fn pin(host: &Path, pack_path: &Path, scan: Scan<'_>) -> Result<Self, FlashAttackError> {
        let abs_host = std::path::absolute(host).map_err(|error| {
            FlashAttackError::Validation(format!(
                "cannot absolutize --bevy-host {}: {error}",
                host.display()
            ))
        })?;
        let host = require_executable_path(&abs_host, "--bevy-host")
            .map_err(FlashAttackError::Validation)?;
        let canonical_pack = canonical_pack_dir(pack_path).map_err(FlashAttackError::Validation)?;
        let host_sha256 = scanned_validation(scan, scan.sha256_file(&host))?;
        let pack = scanned_validation(scan, scan.pack_fingerprint(&canonical_pack))?;
        Ok(Self {
            host,
            host_sha256,
            pack,
        })
    }

    fn verify_unchanged(&self, scan: Scan<'_>) -> Result<(), FlashAttackError> {
        let current_host = scanned_runtime(scan, scan.sha256_file(&self.host))?;
        if current_host != self.host_sha256 {
            return Err(FlashAttackError::Runtime(
                "Bevy host executable changed during flash-attack verification".into(),
            ));
        }
        let current_pack =
            scanned_runtime(scan, scan.pack_fingerprint(Path::new(&self.pack.root)))?;
        if current_pack != self.pack {
            return Err(FlashAttackError::Runtime(
                "runtime pack changed during flash-attack verification".into(),
            ));
        }
        Ok(())
    }

    fn provenance(&self, scan: Scan<'_>) -> Result<Value, FlashAttackError> {
        let entries_bytes = serde_json::to_vec(&self.pack.entries)
            .map_err(|error| FlashAttackError::Runtime(format!("encode pack entries: {error}")))?;
        let pack_files_sha256 = scanned_runtime(scan, scan.sha256_bytes(&entries_bytes))?;
        Ok(json!({
            "host": self.host,
            "host_sha256": self.host_sha256,
            "runtime_pack": self.pack.root,
            "pack_manifest_sha256": self.pack.manifest_sha256,
            "pack_files_sha256": pack_files_sha256,
        }))
    }
}

fn check_case_dir(case_dir: &Path) -> Result<(), String> {
    match fs::symlink_metadata(case_dir) {
        Ok(meta) if !meta.file_type().is_symlink() && meta.is_dir() => Ok(()),
        Ok(_) => Err(format!(
            "case scratch {} is not a real directory",
            case_dir.display()
        )),
        Err(error) => Err(format!(
            "cannot inspect case scratch {}: {error}",
            case_dir.display()
        )),
    }
}

fn check_case_saves(case_dir: &Path) -> Vec<String> {
    let mut failures = Vec::new();
    let saves = case_dir.join("saves");
    let meta = match fs::symlink_metadata(&saves) {
        Ok(meta) => meta,
        Err(error) => {
            failures.push(format!(
                "missing saves directory {}: {error}",
                saves.display()
            ));
            return failures;
        }
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        failures.push(format!("saves {} is not a real directory", saves.display()));
        return failures;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o7777 != 0o700 {
            failures.push("case saves directory must remain private (0700)".into());
        }
    }
    match fs::read_dir(&saves) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                failures.push(format!(
                    "flash-attack case wrote unexpected saves in {}",
                    saves.display()
                ));
            }
        }
        Err(error) => {
            failures.push(format!("cannot inspect {}: {error}", saves.display()));
        }
    }
    failures
}

type CaptureHashes = BTreeMap<String, String>;

struct CaseEvaluation {
    report: Option<Value>,
    captures_sha256: Option<CaptureHashes>,
    failures: Vec<String>,
}

fn check_adapter_and_captures(
    report: &Value,
    case: &FlashAttackCase,
    case_dir: &Path,
    scan: Scan<'_>,
) -> Result<(Option<CaptureHashes>, Vec<String>), FlashAttackError> {
    let mut failures = Vec::new();
    let actual_formation = report.get("formation").and_then(Value::as_str);
    if actual_formation != Some(case.formation_hex().as_str()) {
        failures.push(format!(
            "report formation {:?} != expected {}",
            actual_formation,
            case.formation_hex()
        ));
    }

    if let Some(adapter_val) = report.get("adapter").filter(|v| v.is_object()) {
        match serde_json::from_value::<BevyAdapterReceipt>(adapter_val.clone()) {
            Ok(adapter) => {
                if let Err(error) = adapter.validate_software_vulkan() {
                    failures.push(error);
                }
            }
            Err(error) => failures.push(format!("invalid Bevy adapter receipt: {error}")),
        }
    }

    if report.get("complete").and_then(Value::as_bool) != Some(true) {
        return Ok((None, failures));
    }

    let mut verified_hashes = BTreeMap::new();
    let captures = report.get("captures").and_then(Value::as_object);
    for label in ["idle", "flash", "final"] {
        let Some(entry) = captures
            .and_then(|c| c.get(label))
            .and_then(Value::as_object)
        else {
            continue;
        };
        let Some(rgb_sha) = entry.get("rgb_sha256").and_then(Value::as_str) else {
            continue;
        };
        let shot = case_dir.join(format!("{label}.png"));
        let file_sha =
            match bevy::checked_labeled_shot(&shot, rgb_sha, &format!("for {label}"), scan) {
                Ok(sha) => sha,
                Err(error) => {
                    scan.check().map_err(FlashAttackError::Interrupted)?;
                    failures.push(format!("{label} capture: {error}"));
                    continue;
                }
            };
        let reported_file_sha = entry.get("capture_file_sha256").and_then(Value::as_str);
        if reported_file_sha != Some(file_sha.as_str()) {
            failures.push(format!(
                "{label} capture_file_sha256 disagrees with {}",
                shot.display()
            ));
            continue;
        }
        verified_hashes.insert(label.to_owned(), file_sha);
    }

    let captures_sha256 = (verified_hashes.len() == 3).then_some(verified_hashes);
    Ok((captures_sha256, failures))
}

fn push_exit_failure(failures: &mut Vec<String>, exec_exit_code: Option<i32>) {
    match exec_exit_code {
        None => failures.push("bevy host timed out".to_owned()),
        Some(0) => {}
        Some(code) => failures.push(format!("bevy exited {code}")),
    }
}

fn evaluate_case_outputs(
    case: &FlashAttackCase,
    case_dir: &Path,
    expected: &std::collections::BTreeSet<i64>,
    attacks: usize,
    exec_exit_code: Option<i32>,
    scan: Scan<'_>,
) -> Result<CaseEvaluation, FlashAttackError> {
    if let Err(error) = check_case_dir(case_dir) {
        let mut failures = vec![error];
        push_exit_failure(&mut failures, exec_exit_code);
        return Ok(CaseEvaluation {
            report: None,
            captures_sha256: None,
            failures,
        });
    }

    let mut failures = check_case_saves(case_dir);
    let report_path = case_dir.join("report.json");
    let (report, captures_sha256) = match fs::symlink_metadata(&report_path) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let exit_label = exec_exit_code
                .map_or_else(|| "timeout".to_owned(), |code| format!("bevy exit {code}"));
            failures.push(format!("no report ({exit_label})"));
            (None, None)
        }
        Err(error) => {
            failures.push(format!("cannot inspect {}: {error}", report_path.display()));
            (None, None)
        }
        Ok(_) => match scan.read_artifact(&report_path, "Bevy flash-attack report") {
            Ok(bytes) => {
                let text = match std::str::from_utf8(&bytes) {
                    Ok(text) => text,
                    Err(error) => {
                        failures.push(format!("invalid UTF-8 in report: {error}"));
                        push_exit_failure(&mut failures, exec_exit_code);
                        return Ok(CaseEvaluation {
                            report: None,
                            captures_sha256: None,
                            failures,
                        });
                    }
                };
                match kit_diag::from_str::<Value>(text) {
                    Ok(value) => {
                        failures.extend(bevy_verdict(&value, expected, attacks));
                        let (hashes, extra) =
                            check_adapter_and_captures(&value, case, case_dir, scan)?;
                        failures.extend(extra);
                        (Some(value), hashes)
                    }
                    Err(error) => {
                        failures.push(format!("invalid report JSON: {}", error.message));
                        (None, None)
                    }
                }
            }
            Err(error) => {
                scan.check().map_err(FlashAttackError::Interrupted)?;
                failures.push(error);
                (None, None)
            }
        },
    };

    push_exit_failure(&mut failures, exec_exit_code);

    Ok(CaseEvaluation {
        report,
        captures_sha256,
        failures,
    })
}

/// Execute `cases` through a prebuilt `psiv-bevy-preview` binary in an empty,
/// pack-disjoint receipt directory, re-verifying host/pack integrity around each
/// case and atomically publishing `<receipt_dir>/receipt.json`.
pub fn run_bevy_flash_attack_cases<F>(
    cases: &[FlashAttackCase],
    receipt_dir: &Path,
    provenance: GitProvenance,
    config: &BevyFlashConfig,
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
    super::cli::validate_bevy_cases(cases).map_err(FlashAttackError::Validation)?;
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

    let scan = Scan::UntilStop(config.cancel.as_deref());
    let expected = load_receipt_enemy_ids(&config.repo_root.join(RECEIPTS_RELATIVE_PATH))
        .map_err(FlashAttackError::Validation)?;
    let pinned = PinnedInputs::pin(&config.bevy_host, &config.runtime_pack, scan)?;
    let bevy_provenance = pinned.provenance(scan)?;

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

    let dir = bevy::receipt_directory(&abs_receipt, Path::new(&pinned.pack.root))
        .map_err(|error| FlashAttackError::Validation(error.to_string()))?;
    let claim = ReceiptClaim::acquire(&dir).map_err(FlashAttackError::Validation)?;
    let mut claim_guard = ClaimGuard::new(claim);
    let env = build_bevy_flash_env(&config.inherited_env);

    let mut results = Vec::with_capacity(cases.len());
    let mut interrupted: Option<String> = None;

    for case in cases {
        if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
            interrupted = Some(reason);
            break;
        }

        let case_dir = claim_guard.path().join(&case.name);
        let run_log = claim_guard.path().join(format!("{}-run.log", case.name));
        if let Some(failure) =
            [&case_dir, &run_log]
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
                host_exit: None,
                seconds: 0.0,
                flash_attacks: 0,
                captures_sha256: None,
                pass: false,
                failures: vec![failure],
            };
            on_case(&refused);
            results.push(refused);
            continue;
        }

        let args = [
            std::ffi::OsString::from("--pack"),
            std::ffi::OsString::from(&pinned.pack.root),
            std::ffi::OsString::from("--scratch"),
            case_dir.as_os_str().to_os_string(),
            std::ffi::OsString::from("flash-attack"),
            std::ffi::OsString::from("--formation"),
            std::ffi::OsString::from(case.formation_hex()),
            std::ffi::OsString::from("--attacks"),
            std::ffi::OsString::from(config.attacks.to_string()),
        ];

        let exec = DriverRun {
            root: &config.repo_root,
            pdeathsig_self_exe: config.pdeathsig_self_exe.as_deref(),
            cancel: config.cancel.as_deref(),
            timeout: config.case_timeout,
            timeout_grace: config.timeout_grace,
            cancel_grace: config.cancel_grace,
        }
        .run_program(pinned.host.as_os_str(), &args, &env, &run_log, |_| {})
        .map_err(FlashAttackError::Runtime)?;
        reap_descendants();

        let case_interrupted = exec
            .interrupted
            .clone()
            .or_else(|| interruption_reason(config.cancel.as_deref()));

        claim_guard.check()?;
        claim_guard.quarantine_unexpected_receipt()?;

        let record_interrupted = |reason: String,
                                  results: &mut Vec<CaseVerdict>,
                                  interrupted: &mut Option<String>,
                                  on_case: &mut F| {
            let verdict = CaseVerdict {
                case: case.name.clone(),
                formation: case.formation_hex(),
                godot_exit: None,
                host_exit: Some(exec.exit_code()),
                seconds: round_tenths(exec.elapsed),
                flash_attacks: 0,
                captures_sha256: None,
                failures: vec![reason.clone()],
                pass: false,
            };
            on_case(&verdict);
            results.push(verdict);
            *interrupted = Some(reason);
        };

        if let Some(reason) = case_interrupted {
            record_interrupted(reason, &mut results, &mut interrupted, &mut on_case);
            break;
        }

        if let Err(error) = pinned.verify_unchanged(scan) {
            match error {
                FlashAttackError::Interrupted(reason) => {
                    record_interrupted(reason, &mut results, &mut interrupted, &mut on_case);
                    break;
                }
                other => return Err(other),
            }
        }
        let CaseEvaluation {
            report,
            captures_sha256,
            mut failures,
        } = match evaluate_case_outputs(
            case,
            &case_dir,
            &expected,
            config.attacks,
            exec.status,
            scan,
        ) {
            Ok(eval) => eval,
            Err(FlashAttackError::Interrupted(reason)) => {
                record_interrupted(reason, &mut results, &mut interrupted, &mut on_case);
                break;
            }
            Err(other) => return Err(other),
        };
        let case_interrupted = interruption_reason(config.cancel.as_deref());
        if let Some(reason) = &case_interrupted {
            failures.push(reason.clone());
        }
        let flashes = flash_attack_count(report.as_ref());
        let verdict = CaseVerdict {
            case: case.name.clone(),
            formation: case.formation_hex(),
            godot_exit: None,
            host_exit: Some(exec.exit_code()),
            seconds: round_tenths(exec.elapsed),
            flash_attacks: flashes,
            captures_sha256,
            pass: case_interrupted.is_none() && failures.is_empty(),
            failures,
        };
        on_case(&verdict);
        results.push(verdict);

        if let Some(reason) = case_interrupted {
            interrupted = Some(reason);
            break;
        }
    }

    if interrupted.is_none() {
        interrupted = interruption_reason(config.cancel.as_deref());
    }
    claim_guard.check()?;
    claim_guard.quarantine_unexpected_receipt()?;

    let mut receipt = FlashAttackReceipt {
        backend: CaptureBackendKind::Bevy,
        git: provenance,
        attacks: config.attacks,
        interrupted,
        run_root: None,
        bevy: Some(bevy_provenance),
        cases: results,
    };
    let receipt_path = publish_cancellable(
        &mut receipt,
        || interruption_reason(config.cancel.as_deref()),
        FlashAttackReceipt::interrupt,
        |report| write_receipt(claim_guard.path(), report),
    )
    .map_err(FlashAttackError::Runtime)?;
    claim_guard.mark_published();
    let interrupted = receipt.interrupted.clone();
    Ok(FlashAttackOutcome {
        receipt,
        receipt_path,
        interrupted,
    })
}
